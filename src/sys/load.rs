//! 这台电脑有多忙：`dct peers` 显示它，以后挑电脑派活也看它。
//!
//! 读不到的项一律 `None`，**不猜**——猜出来的「空闲」会把活派到一台实际很忙
//! 的电脑上。解析都是纯函数，跟读的动作分开，这样每个平台的格式在哪台机器上
//! 都测得到。
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// `serde(default)`：这东西跨电脑传，两边版本不一定一样，少一项不该让整包解不开。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineLoad {
    /// `std::env::consts::ARCH`。
    pub arch: String,
    pub cores: Option<u32>,
    pub mem_total_mb: Option<u64>,
    pub mem_free_percent: Option<u8>,
    /// 1 分钟负载 / 核数 × 100，可以超过 100。Windows 没有负载这个概念，是 `None`。
    pub load_percent: Option<u32>,
    pub gpu: Option<Gpu>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gpu {
    pub name: String,
    pub busy_percent: Option<u8>,
}

/// 缓存多旧就该重读。
pub const STALE_AFTER: Duration = Duration::from_secs(10);
/// `nvidia-smi` 卡住（驱动坏了的机器上见得到）最多等多久。
const GPU_TIMEOUT: Duration = Duration::from_secs(2);
/// `memory_pressure` 最多等多久。内存吃紧时它本身就慢，给宽一点。
#[cfg(target_os = "macos")]
const MEMORY_TIMEOUT: Duration = Duration::from_secs(5);

// ---------- 解析 ----------

/// `memory_pressure` 的 "System-wide memory free percentage: 36%"。
pub fn parse_memory_pressure(out: &str) -> Option<u8> {
    let rest = out.split("free percentage:").nth(1)?;
    let n: u8 = rest.trim_start().split('%').next()?.trim().parse().ok()?;
    (n <= 100).then_some(n)
}

/// `/proc/meminfo` 里一项，单位 kB。
fn meminfo_kb(s: &str, key: &str) -> Option<u64> {
    s.lines()
        .find_map(|l| l.strip_prefix(key))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()
}

/// `/proc/meminfo` 的 MemAvailable / MemTotal。
pub fn parse_meminfo(s: &str) -> Option<u8> {
    percent_of(
        meminfo_kb(s, "MemAvailable:")?,
        meminfo_kb(s, "MemTotal:")?,
    )
}

/// `/proc/meminfo` 的总内存，MB。
pub fn parse_meminfo_total_mb(s: &str) -> Option<u64> {
    meminfo_kb(s, "MemTotal:")
        .map(|kb| kb / 1024)
        .filter(|mb| *mb > 0)
}

fn percent_of(part: u64, total: u64) -> Option<u8> {
    (total > 0).then(|| (part.saturating_mul(100) / total).min(100) as u8)
}

/// `nvidia-smi --query-gpu=name,utilization.gpu --format=csv,noheader,nounits`
/// 的第一行。没有逗号的是报错文字，不是显卡。
pub fn parse_nvidia_smi(out: &str) -> Option<Gpu> {
    let (name, busy) = out.lines().next()?.rsplit_once(',')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(Gpu {
        name: name.to_string(),
        busy_percent: busy.trim().parse().ok().filter(|n| *n <= 100),
    })
}

/// 1 分钟负载摊到每个核上。
pub fn load_percent(load: f64, cores: u32) -> Option<u32> {
    (cores > 0 && load.is_finite() && load >= 0.0)
        .then(|| (load * 100.0 / f64::from(cores)).round() as u32)
}

// ---------- 读 ----------

/// 跑一条只回答「是不是」的命令：退出码 0 = 是，别的 = 不是；
/// 起不来、超时 = `None`。
pub fn exit_ok(argv: &[String], timeout: Duration) -> Option<bool> {
    // Windows 上 npm 装的是 `.cmd`，不能直接起，要过这一层。
    let argv = crate::sys::shell::launch_argv(argv);
    let (cmd, args) = argv.split_first()?;
    let mut c = Command::new(cmd);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    crate::sys::proc::no_console(&mut c);
    let mut child = c.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s.success()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// 同 [`run_limited`]，收一行 profile 里写的命令。
pub fn output(argv: &[String], timeout: Duration) -> Option<String> {
    let argv = crate::sys::shell::launch_argv(argv);
    let (cmd, args) = argv.split_first()?;
    run_limited(Command::new(cmd).args(args), timeout)
}

/// 跑一条只读命令拿它的标准输出；超时就杀掉。命令缺、退出码非零都是 `None`。
fn run_limited(cmd: &mut Command, timeout: Duration) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 守护进程没有控制台，不给这个标志会闪一个黑框。
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut pipe = child.stdout.take()?;
    // 边跑边读：等它退了再读，输出多一点就会把管道塞满、两边互相等。
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if std::io::Read::read_to_end(&mut pipe, &mut buf).is_ok() {
            let _ = tx.send(buf);
        }
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let left = deadline.saturating_duration_since(Instant::now());
    let out = rx.recv_timeout(left.max(Duration::from_millis(100))).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// 空闲内存百分比；读不到（别的系统、命令缺）= `None`，不拦。
///
/// `judge::serve` 起本地模型前看的就是它。Windows 那一支只给 `read_machine`
/// 用，不在这里：加进来会改变那边「读不到就不拦」的行为。
pub fn system_free_percent() -> Option<u8> {
    #[cfg(target_os = "macos")]
    {
        parse_memory_pressure(&run_limited(
            &mut Command::new("memory_pressure"),
            MEMORY_TIMEOUT,
        )?)
    }
    #[cfg(target_os = "linux")]
    {
        parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// (总内存 MB, 空闲百分比)。
fn read_memory() -> (Option<u64>, Option<u8>) {
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        (parse_meminfo_total_mb(&s), parse_meminfo(&s))
    }
    #[cfg(target_os = "macos")]
    {
        let mut bytes: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        // SAFETY: 名字以 NUL 结尾，出参指向一个 u64，长度如实给。
        let ok = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                std::ptr::addr_of_mut!(bytes).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        (
            (ok && bytes > 0).then_some(bytes >> 20),
            system_free_percent(),
        )
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{
            GlobalMemoryStatusEx, MEMORYSTATUSEX,
        };
        // SAFETY: 全零是这个纯数据结构的合法值；调用前按文档填 dwLength。
        let mut st: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut st) } == 0 {
            return (None, None);
        }
        (
            (st.ullTotalPhys > 0).then_some(st.ullTotalPhys >> 20),
            percent_of(st.ullAvailPhys, st.ullTotalPhys),
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        (None, None)
    }
}

#[cfg(unix)]
fn read_load_average() -> Option<f64> {
    let mut v = [0f64; 1];
    // SAFETY: 缓冲区长度和要的个数一致。
    (unsafe { libc::getloadavg(v.as_mut_ptr(), 1) } == 1).then(|| v[0])
}

#[cfg(not(unix))]
fn read_load_average() -> Option<f64> {
    None
}

fn read_gpu() -> Option<Gpu> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=name,utilization.gpu",
        "--format=csv,noheader,nounits",
    ]);
    parse_nvidia_smi(&run_limited(&mut cmd, GPU_TIMEOUT)?)
}

/// 现读一遍。要起子进程，**别在持锁或答复别人的路上直接调**，走 `Sampler`。
pub fn read_machine() -> MachineLoad {
    let cores = std::thread::available_parallelism()
        .ok()
        .map(|n| n.get() as u32);
    let (mem_total_mb, mem_free_percent) = read_memory();
    MachineLoad {
        arch: std::env::consts::ARCH.to_string(),
        cores,
        mem_total_mb,
        mem_free_percent,
        load_percent: cores.and_then(|c| load_percent(read_load_average()?, c)),
        gpu: read_gpu(),
    }
}

// ---------- 缓存 ----------

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;
type Reader<T> = Arc<dyn Fn() -> T + Send + Sync>;

struct State<T> {
    value: Option<(T, Instant)>,
    refreshing: bool,
}

struct Shared<T> {
    state: Mutex<State<T>>,
    done: Condvar,
}

impl<T> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// 放下「正在读」的牌子。用 `Drop` 是为了读的那一下 panic 了也放得下，
/// 否则从此再也不会刷新。
struct Refreshing<T>(Arc<Shared<T>>);

impl<T> Drop for Refreshing<T> {
    fn drop(&mut self) {
        self.0.lock().refreshing = false;
        self.0.done.notify_all();
    }
}

/// 读起来慢的东西的缓存：`latest` 立刻回手上的，旧了就在后台重读一次。
///
/// 答复别的电脑的那条路攥着 `Mesh` 锁，慢一下整个组的收发都跟着停。
pub struct Sampler<T = MachineLoad> {
    shared: Arc<Shared<T>>,
    clock: Clock,
    reader: Reader<T>,
}

impl Sampler {
    pub fn system() -> Sampler {
        Sampler::new(Arc::new(Instant::now), Arc::new(read_machine))
    }
}

impl<T: Clone + Send + 'static> Sampler<T> {
    pub fn new(clock: Clock, reader: Reader<T>) -> Sampler<T> {
        Sampler {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    value: None,
                    refreshing: false,
                }),
                done: Condvar::new(),
            }),
            clock,
            reader,
        }
    }

    /// 手上的那一份和它几秒前读的（还没读到过是 `None`）。从不等。
    pub fn latest(&self) -> Option<(T, Duration)> {
        let now = (self.clock)();
        let mut st = self.shared.lock();
        let value = st
            .value
            .as_ref()
            .map(|(v, at)| (v.clone(), now.saturating_duration_since(*at)));
        let fresh = st
            .value
            .as_ref()
            .is_some_and(|(_, at)| now.duration_since(*at) <= STALE_AFTER);
        if !fresh && !st.refreshing {
            st.refreshing = true;
            drop(st);
            let guard = Refreshing(self.shared.clone());
            let (clock, reader) = (self.clock.clone(), self.reader.clone());
            // 起不了线程时闭包连同 `guard` 一起被丢掉，牌子自己就放下了。
            let _ = std::thread::Builder::new()
                .name("dct-load".into())
                .spawn(move || {
                    let v = reader();
                    guard.0.lock().value = Some((v, clock()));
                });
        }
        value
    }

    /// 不超过 `STALE_AFTER` 的一份；手上的旧了就等后台读完，最多等 `wait`。
    /// 等不到是 `None`，**不拿旧的充数**。会等，绝不能在 `Mesh` 锁里调。
    pub fn fresh(&self, wait: Duration) -> Option<T> {
        let deadline = Instant::now() + wait;
        loop {
            match self.latest() {
                Some((v, age)) if age <= STALE_AFTER => return Some(v),
                _ => {}
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            let st = self.shared.lock();
            if st.refreshing {
                drop(self.shared.done.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()));
            } else {
                // 读的线程没起来，或者刚读完：别空转。
                drop(st);
                std::thread::sleep(Duration::from_millis(10).min(left));
            }
        }
    }

    /// 等后台那一次读完（测试用，省得睡着等）。
    #[cfg(test)]
    pub(crate) fn wait(&self) {
        let mut st = self.shared.lock();
        while st.refreshing {
            st = self
                .shared
                .done
                .wait(st)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_waits_for_a_new_reading_and_never_settles_for_an_old_one() {
        let base = Instant::now();
        let secs = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let n = Arc::new(AtomicU32::new(0));
        let (c, r) = (secs.clone(), n.clone());
        let s = Sampler::new(
            Arc::new(move || base + Duration::from_secs(c.load(Ordering::SeqCst))),
            Arc::new(move || r.fetch_add(1, Ordering::SeqCst) + 1),
        );
        assert_eq!(s.fresh(Duration::from_secs(5)), Some(1));
        secs.store(3600, Ordering::SeqCst);
        assert_eq!(s.latest(), Some((1, Duration::from_secs(3600))), "旧的带着岁数");
        assert_eq!(s.fresh(Duration::from_secs(5)), Some(2));

        let stuck: Sampler<u32> = Sampler::new(
            Arc::new(Instant::now),
            Arc::new(|| {
                std::thread::sleep(Duration::from_secs(2));
                1
            }),
        );
        assert_eq!(stuck.fresh(Duration::from_millis(50)), None);
    }

    #[test]
    #[cfg(unix)]
    fn exit_ok_reads_the_exit_code_and_gives_up_on_a_hang() {
        let sh = |s: &str| vec!["sh".to_string(), "-c".into(), s.into()];
        let t = Duration::from_secs(5);
        assert_eq!(exit_ok(&sh("exit 0"), t), Some(true));
        assert_eq!(exit_ok(&sh("exit 1"), t), Some(false));
        assert_eq!(exit_ok(&["no-such-command-xyz".into()], t), None);
        assert_eq!(exit_ok(&sh("sleep 5"), Duration::from_millis(50)), None);
    }

    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;

    #[test]
    fn memory_readings_parse() {
        assert_eq!(
            parse_memory_pressure("x\nSystem-wide memory free percentage: 36%\n"),
            Some(36)
        );
        for bad in ["", "nope", "free percentage: many%", "free percentage: 200%"] {
            assert_eq!(parse_memory_pressure(bad), None, "{bad:?}");
        }
        let s = "MemTotal:  2048000 kB\nMemFree: 1 kB\nMemAvailable:  512000 kB\n";
        assert_eq!(parse_meminfo(s), Some(25));
        assert_eq!(parse_meminfo_total_mb(s), Some(2000));
        for bad in ["", "garbage", "MemTotal: 0 kB\nMemAvailable: 0 kB\n"] {
            assert_eq!(parse_meminfo(bad), None, "{bad:?}");
            assert_eq!(parse_meminfo_total_mb(bad), None, "{bad:?}");
        }
        // 荒唐的大数不许溢出 panic。
        let huge = format!("MemTotal: {0} kB\nMemAvailable: {0} kB\n", u64::MAX);
        assert!(parse_meminfo(&huge).is_some_and(|p| p <= 100));
    }

    #[test]
    fn gpu_line_parses() {
        let g = |name: &str, busy| {
            Some(Gpu {
                name: name.into(),
                busy_percent: busy,
            })
        };
        assert_eq!(parse_nvidia_smi("NVIDIA GB10, 0\n"), g("NVIDIA GB10", Some(0)));
        assert_eq!(
            parse_nvidia_smi("RTX 4090, 37\r\nRTX 3060, 99\r\n"),
            g("RTX 4090", Some(37))
        );
        assert_eq!(parse_nvidia_smi("NVIDIA GB10, [N/A]\n"), g("NVIDIA GB10", None));
        assert_eq!(parse_nvidia_smi("X, 250"), g("X", None));
        for bad in [
            "",
            "\n",
            ", 5",
            "NVIDIA-SMI has failed because it couldn't communicate with the driver.",
        ] {
            assert_eq!(parse_nvidia_smi(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn load_is_divided_by_cores() {
        assert_eq!(load_percent(0.6, 20), Some(3));
        assert_eq!(load_percent(30.0, 10), Some(300));
        assert_eq!(load_percent(1.0, 0), None);
        assert_eq!(load_percent(-1.0, 4), None);
        assert_eq!(load_percent(f64::NAN, 4), None);
    }

    #[test]
    fn this_machine_reads_its_basics() {
        let m = read_machine();
        assert_eq!(m.arch, std::env::consts::ARCH);
        assert!(m.cores.is_some_and(|c| c > 0));
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        assert!(m.mem_total_mb.is_some_and(|mb| mb > 0));
        #[cfg(unix)]
        assert!(m.load_percent.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_command_is_killed() {
        let start = Instant::now();
        let mut cmd = Command::new("sleep");
        cmd.arg("30");
        assert_eq!(run_limited(&mut cmd, Duration::from_millis(100)), None);
        assert!(start.elapsed() < Duration::from_secs(10));
        assert_eq!(
            run_limited(Command::new("echo").arg("hi"), Duration::from_secs(5)),
            Some("hi\n".into())
        );
        assert_eq!(
            run_limited(&mut Command::new("false"), Duration::from_secs(5)),
            None
        );
        assert_eq!(
            run_limited(&mut Command::new("dct-no-such-command"), Duration::from_secs(5)),
            None
        );
    }

    fn fake_clock() -> (Clock, Arc<Mutex<Instant>>) {
        let now = Arc::new(Mutex::new(Instant::now()));
        let n = now.clone();
        (Arc::new(move || *n.lock().unwrap()), now)
    }

    #[test]
    fn latest_never_waits_and_never_reads_twice_at_once() {
        let (clock, now) = fake_clock();
        let (go, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let reads = Arc::new(AtomicU32::new(0));
        let n = reads.clone();
        let s = Sampler::new(
            clock,
            Arc::new(move || {
                gate.lock().unwrap().recv().unwrap();
                n.fetch_add(1, Ordering::SeqCst) + 1
            }),
        );
        // 读的那一下卡着：调用方拿到「还没有」就走。
        assert_eq!(s.latest().map(|(v, _)| v), None);
        assert_eq!(s.latest().map(|(v, _)| v), None);
        go.send(()).unwrap();
        s.wait();
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        // 不到 10 秒：给缓存，不重读。
        assert_eq!(s.latest().map(|(v, _)| v), Some(1));
        s.wait();
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        // 旧了：先回旧值，后台读一次。
        *now.lock().unwrap() += STALE_AFTER + Duration::from_secs(1);
        assert_eq!(s.latest().map(|(v, _)| v), Some(1));
        assert_eq!(s.latest().map(|(v, _)| v), Some(1));
        go.send(()).unwrap();
        s.wait();
        assert_eq!(s.latest().map(|(v, _)| v), Some(2));
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_panicking_read_does_not_stop_later_ones() {
        let (clock, _) = fake_clock();
        let reads = Arc::new(AtomicU32::new(0));
        let n = reads.clone();
        let s = Sampler::new(
            clock,
            Arc::new(move || {
                let i = n.fetch_add(1, Ordering::SeqCst);
                assert!(i > 0, "第一次故意失败");
                i
            }),
        );
        assert_eq!(s.latest().map(|(v, _)| v), None);
        s.wait();
        assert_eq!(s.latest().map(|(v, _)| v), None);
        s.wait();
        assert_eq!(s.latest().map(|(v, _)| v), Some(1));
    }
}
