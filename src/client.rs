use anyhow::Result;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::proto::{Request, Response};
use crate::sys::ipc::Stream;

/// 读超时：TUI 主循环在 `term.draw` 之前会先发 `List`，守护进程一卡住整个界面
/// 就会跟着冻结，连 `q` 都按不动。5 秒对正常操作留了充分余量。
/// `pub(crate)`：`pair_http` 的超时必须能被断言压在这个数之内——
/// `/pair/start` 是同步的，界面那条连接就在它上面等。让那条测试引用
/// 这个常量而不是抄一个 `5`，是为了将来改这里的人会看到红。
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// 换掉 socket 那头的守护进程：先请它走，走不动就硬来，然后拉一个新的
/// 起来，确认新的真的能服务了才返回。
///
/// **这会杀掉所有正在跑的会话**，因为 pty 就在守护进程里。调用方必须先问过
/// 用户——这是这个产品最不该擅自做的一件事（「关掉窗口不影响会话」是它的
/// 立身之本）。
pub fn restart_daemon(socket: &Path, exe: &Path) -> Result<()> {
    let old = Client::connect(socket)
        .ok()
        .and_then(|c| c.peer_pid())
        .ok_or_else(|| crate::proto::coded(crate::proto::ErrorCode::DaemonNotResponding))?;

    // 先礼后兵：守护进程收到 SIGTERM 会自己把 pty 收拾干净。给两秒，
    // 还赖着就硬来。
    //
    // **Windows 上没有「先礼」这一档**——`ask_to_stop` 在那边就是硬杀
    // （见 `sys::proc` 开头）。这里的两段式于是退化成一段，代价写在
    // 那个文件里：pty 子进程要靠 job object 兜底，而不是靠守护进程
    // 自己收尾。
    crate::sys::proc::ask_to_stop(old);
    let gone = wait_up_to(Duration::from_secs(2), || !process_alive(old));
    if !gone {
        crate::sys::proc::hard_kill(old);
        wait_up_to(Duration::from_secs(2), || !process_alive(old));
    }

    spawn_daemon(exe, socket)?;

    // 「连得上」不等于「能服务」：旧进程死掉时留下的 socket 文件照样摆在那。
    // 一定要真发一条请求，而且要发 Hello——新起来的那个必须是同一号协议，
    // 否则这次重启什么也没解决。
    let up = wait_up_to(Duration::from_secs(5), || {
        Client::connect(socket)
            .ok()
            .and_then(|mut c| c.protocol())
            .is_some_and(|v| v == crate::proto::PROTOCOL_VERSION)
    });
    if !up {
        return Err(crate::proto::coded(
            crate::proto::ErrorCode::DaemonNotResponding,
        ));
    }
    Ok(())
}

/// 拉起一个守护进程，脱离当前终端。
///
/// 「脱离」具体怎么做按平台分（`sys::proc::spawn_detached`）：Unix 上是
/// `setsid`，Windows 上是 `DETACHED_PROCESS`。两边要的是同一件事——关掉
/// 终端窗口不能把它一起带走，而那正是这个产品存在的理由。
///
/// socket 路径显式传给子进程，不让它自己从 `HOME` 推：重启这条路上「换掉的是
/// 哪个 socket」必须只有一个说法。
pub fn spawn_daemon(exe: &Path, socket: &Path) -> Result<()> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("daemon")
        .arg(socket)
        // 守护进程的输出必须全部丢弃：它和 TUI 共用同一个终端，
        // 任何一行 stderr 都会直接糊在界面上。
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::sys::proc::spawn_detached(&mut cmd)?;
    Ok(())
}

/// 平稳重启的最后一步：起一个脱离任何会话的小进程 `exe __swap <旧后台pid> <socket>`。
/// 旧后台自己马上就要退出，而重启可能是在 dct 会话里敲的——会话一断，
/// 「等旧的走、再起新的」这件事不能跟着没。脱离的办法同 `spawn_daemon`。
pub fn spawn_swap(old_pid: u32, socket: &Path, exe: &Path) -> Result<()> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("__swap")
        .arg(old_pid.to_string())
        .arg(socket)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::sys::proc::spawn_detached(&mut cmd)?;
    Ok(())
}

/// 等旧后台退出，最多 `grace`。返回 true = 自己走了；false = 超时，已被硬杀。
fn wait_old_gone(pid: u32, grace: Duration) -> bool {
    if wait_up_to(grace, || !process_alive(pid)) {
        return true;
    }
    crate::sys::proc::hard_kill(pid);
    wait_up_to(Duration::from_secs(2), || !process_alive(pid));
    false
}

/// 失败原因追加一行到 `<socket 所在目录>/daemon.log`。写不进去就算了。
fn log_swap_failure(socket: &Path, reason: &str) {
    append_daemon_log(socket, &format!("平稳重启失败：{reason}"));
}

/// 往 `<socket 所在目录>/daemon.log` 追加一行 `[unix 秒] 内容`。写不进去就算了。
///
/// 这是那些 stderr 被丢掉的进程（`spawn_daemon` 拉起的守护进程、`__swap`）
/// 唯一能留下话的地方。
pub(crate) fn append_daemon_log(socket: &Path, text: &str) {
    let Some(dir) = socket.parent() else { return };
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{secs}] {text}\n");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("daemon.log"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 平稳重启后新后台最多等它多久开始应答。新后台一起来就应答（会话在它
/// 后台慢慢接回），这里留足余量给慢机器。
pub const NEW_DAEMON_HELLO_WAIT: Duration = Duration::from_secs(30);

/// `dct __swap` 的本体：等旧后台走（最多 `grace`，超时硬杀），起新后台，
/// 等它真能应答且协议号对上（最多 `NEW_DAEMON_HELLO_WAIT`）。失败写 daemon.log。
pub fn swap_daemon(old_pid: u32, socket: &Path, exe: &Path, grace: Duration) -> Result<()> {
    if old_pid != 0 {
        wait_old_gone(old_pid, grace);
    }
    if let Err(e) = spawn_daemon(exe, socket) {
        log_swap_failure(socket, "新的后台没能启动，请手动再启动一次 dct。");
        return Err(e);
    }
    let up = wait_up_to_every(NEW_DAEMON_HELLO_WAIT, Duration::from_millis(250), || {
        Client::connect(socket)
            .ok()
            .and_then(|mut c| c.protocol())
            .is_some_and(|v| v == crate::proto::PROTOCOL_VERSION)
    });
    if !up {
        log_swap_failure(socket, "新的后台起来后一直没有应答，请手动再启动一次 dct。");
        return Err(crate::proto::coded(
            crate::proto::ErrorCode::DaemonNotResponding,
        ));
    }
    Ok(())
}

fn process_alive(pid: u32) -> bool {
    crate::sys::proc::alive(pid)
}

pub(crate) fn wait_up_to(limit: Duration, cond: impl FnMut() -> bool) -> bool {
    wait_up_to_every(limit, Duration::from_millis(50), cond)
}

/// 同 `wait_up_to`，自己定多久问一次。
pub(crate) fn wait_up_to_every(
    limit: Duration,
    every: Duration,
    mut cond: impl FnMut() -> bool,
) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(every);
    }
    cond()
}

/// 一条到守护进程的连接。
///
/// **超时之后必须丢掉连接重连，不能接着用。** 超时只是"这次没等到"，
/// 迟到的响应仍然会留在 socket 里；接着发下一个请求就会读到上一次的
/// 响应，从此每次都差一格，界面会永远显示错的东西。丢掉重连是唯一
/// 能保证请求和响应对得上的办法。
pub struct Client {
    socket: PathBuf,
    conn: Option<Conn>,
    /// 守着「后台是不是换了一个」（`guard_instance` 打开）：记着连上的那个
    /// 后台的开机编号。
    instance: Option<u64>,
    /// 已经问过一次开机编号了（不管答没答上来）。之后编号**有任何变化**都
    /// 算换了后台，包括「上次答不上来、这次答上了」：从这个功能之前的旧后台
    /// 重启到新后台，正是这一种。
    asked: bool,
    guard: bool,
    /// 重连上的是另一个后台了，还没被 `take_new_daemon` 取走。这期间所有
    /// 请求一律不发：手里的会话编号指的已经不是原来那些会话了。
    new_daemon: bool,
}

struct Conn {
    reader: BufReader<Stream>,
    writer: Stream,
}

impl Client {
    pub fn connect(socket: &Path) -> Result<Client> {
        let mut c = Client {
            socket: socket.to_path_buf(),
            conn: None,
            instance: None,
            asked: false,
            guard: false,
            new_daemon: false,
        };
        c.reconnect()?;
        Ok(c)
    }

    /// 打开「后台换没换」的看守（界面用）。之后每次断线重连，都先问一句
    /// 开机编号；跟原来的不一样，就不发这次请求、报错，直到调用方用
    /// `take_new_daemon` 认领这件事。
    ///
    /// 为什么要它：重启之后新后台按自己的顺序给会话编号，界面手里的「7 号」
    /// 可能已经是另一个项目里的另一个 agent——用户接着打的字和回车会落到
    /// 那里去。
    pub fn guard_instance(&mut self) {
        self.guard = true;
        if !self.asked {
            self.instance = self.ask_instance();
            self.asked = true;
        }
    }

    /// 这条连接连的是哪个 socket。看板给每台别的电脑另开一条连接
    /// （`ui::remote::Feed`），要从这里知道连哪。
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// 重连上的是不是另一个后台（问一次就清掉）。
    pub fn take_new_daemon(&mut self) -> bool {
        std::mem::take(&mut self.new_daemon)
    }

    fn ask_instance(&mut self) -> Option<u64> {
        match self.try_call(&Request::Instance) {
            Ok(Response::Instance { id }) => Some(id),
            _ => None,
        }
    }

    fn reconnect(&mut self) -> Result<()> {
        let stream = Stream::connect(&self.socket)
            .map_err(|_| crate::proto::coded(crate::proto::ErrorCode::DaemonNotResponding))?;
        stream
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(|_| crate::proto::coded(crate::proto::ErrorCode::DaemonNotResponding))?;
        self.conn = Some(Conn {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
        });
        Ok(())
    }

    /// 「你是几号协议？」`None` 表示答不上来——老到不认识 `Hello` 的守护进程
    /// 会解析失败，而**答不上来本身就是答案**：那一定不是跟本界面同一份源码
    /// 编出来的。
    pub fn protocol(&mut self) -> Option<u32> {
        match self.call(Request::Hello) {
            Ok(Response::Hello { protocol }) => Some(protocol),
            _ => None,
        }
    }

    /// socket 那头那个进程的 pid。
    ///
    /// 不靠进程名匹配（旧守护进程可能是从完全不同的路径起的），也不靠守护
    /// 进程自己配合——需要换掉的恰恰是那些老到不认识任何新请求的。怎么问
    /// 按平台分，各自能问到什么强度见 `sys::ipc::peer_pid_of`。
    pub fn peer_pid(&self) -> Option<u32> {
        let stream = &self.conn.as_ref()?.writer;
        crate::sys::ipc::peer_pid_of(stream, &self.socket)
    }

    /// 手里没有连接就重连；开着看守的话，重连上之后先认一认是不是同一个后台。
    fn ensure_conn(&mut self) -> Result<()> {
        let refused = || crate::proto::coded(crate::proto::ErrorCode::DaemonNotResponding);
        if self.new_daemon {
            return Err(refused());
        }
        if self.conn.is_some() {
            return Ok(());
        }
        self.reconnect()?;
        if self.guard {
            let now = self.ask_instance();
            if self.asked && now != self.instance {
                self.instance = now;
                self.new_daemon = true;
                return Err(refused());
            }
            self.instance = now;
            self.asked = true;
        }
        Ok(())
    }

    pub fn call(&mut self, req: Request) -> Result<Response> {
        self.ensure_conn()?;
        match self.try_call(&req) {
            Ok(resp) => Ok(resp),
            Err(e) => {
                // 任何一次读写出错（含超时）都意味着这条连接的请求/响应
                // 可能已经错位，不能再用。下次调用会自动重连。
                self.conn = None;
                Err(e)
            }
        }
    }

    /// 同 `call`，但这一次最多等 `timeout`。给守护进程要替你打一趟网络的
    /// 请求用（`MeshLogin` 要去网关换令牌、`MeshJoin` 要问别的电脑）：
    /// `READ_TIMEOUT` 是按「守护进程在本机答一句」定的，五秒不够。
    pub fn call_within(&mut self, req: Request, timeout: Duration) -> Result<Response> {
        self.ensure_conn()?;
        if let Some(c) = &self.conn {
            c.reader.get_ref().set_read_timeout(Some(timeout))?;
        }
        let r = self.call(req);
        if let Some(c) = &self.conn {
            let _ = c.reader.get_ref().set_read_timeout(Some(READ_TIMEOUT));
        }
        r
    }

    fn try_call(&mut self, req: &Request) -> Result<Response> {
        let conn = self
            .conn
            .as_mut()
            .ok_or_else(|| crate::proto::coded(crate::proto::ErrorCode::DaemonNotResponding))?;
        writeln!(conn.writer, "{}", serde_json::to_string(req)?)?;
        conn.writer.flush()?;

        let mut line = String::new();
        let n = conn
            .reader
            .read_line(&mut line)
            .map_err(|_| crate::proto::coded(crate::proto::ErrorCode::DaemonNotResponding))?;
        if n == 0 {
            return Err(crate::proto::coded(
                crate::proto::ErrorCode::DaemonNotResponding,
            ));
        }
        Ok(serde_json::from_str(&line)?)
    }
}

#[cfg(all(test, unix))]
mod swap_tests {
    use super::*;

    /// 起一个子进程，并在后台线程里 wait 它——否则被杀后留下僵尸，
    /// `kill(pid, 0)` 仍然成功，测不出「已不在」。
    fn spawn_reaped(secs: &str) -> u32 {
        let mut child = std::process::Command::new("sleep")
            .arg(secs)
            .spawn()
            .unwrap();
        let pid = child.id();
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        pid
    }

    #[test]
    fn swap_waits_for_old_process_then_hard_kills_it() {
        let pid = spawn_reaped("30");
        assert!(!wait_old_gone(pid, Duration::from_millis(200)));
        assert!(!process_alive(pid));

        let pid = spawn_reaped("0.1");
        assert!(wait_old_gone(pid, Duration::from_secs(5)));
    }
}

#[cfg(all(test, unix))]
mod instance_tests {
    use super::*;
    use std::sync::Arc;

    /// 让上一个后台「走掉」：进程内的后台线程停不下来，就把它的 socket
    /// 和那把「socket 归我」的锁一起从路径上拿走——在下一个后台看来，
    /// 这跟上一个进程退出了是一回事（见 `sys::ipc::bind_private`）。
    fn forget_daemon(sock: &Path) {
        std::fs::remove_file(sock).unwrap();
        let mut lock = sock.as_os_str().to_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(lock);
    }

    fn start_daemon(sock: &Path) {
        let (s, m) = (
            sock.to_path_buf(),
            Arc::new(crate::session::SessionManager::new()),
        );
        std::thread::spawn(move || {
            let _ = crate::daemon::run_with_manager(&s, m);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while Client::connect(sock).is_err() {
            assert!(std::time::Instant::now() < deadline, "后台没起来");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// C1：重启之后界面自己重连上的是另一个后台，手里的「7 号」已经不是原来
    /// 那个会话。看守打开时，重连上新后台的那次请求**不发出去**、报错，等
    /// 界面认领（`take_new_daemon`）之后才照常发。
    #[test]
    fn a_reconnect_to_a_new_daemon_is_refused_until_acknowledged() {
        let home = tempfile::tempdir().unwrap();
        let sock = home.path().join("d.sock");
        start_daemon(&sock);
        let mut c = Client::connect(&sock).unwrap();
        c.guard_instance();
        assert!(matches!(c.call(Request::List), Ok(Response::Sessions(_))));

        // 同一个后台，断了重连：照常。
        c.conn = None;
        assert!(matches!(c.call(Request::List), Ok(Response::Sessions(_))));
        assert!(!c.take_new_daemon());

        // 换一个后台占住同一个 socket，再断一次。
        forget_daemon(&sock);
        start_daemon(&sock);
        c.conn = None;
        assert!(c.call(Request::List).is_err(), "新后台上的第一句不能发出去");
        assert!(c.call(Request::List).is_err(), "认领之前一直不发");
        assert!(c.take_new_daemon());
        assert!(matches!(c.call(Request::List), Ok(Response::Sessions(_))));
        assert!(!c.take_new_daemon());
    }

    /// 一个只会答 `List` 的「旧后台」：不认识 `Instance`，跟这个功能之前的
    /// 旧 dct 一样回一句错。
    fn start_old_daemon(sock: &Path) {
        use std::io::{BufRead, Write};
        let listener = std::os::unix::net::UnixListener::bind(sock).unwrap();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { return };
                std::thread::spawn(move || {
                    let mut w = conn.try_clone().unwrap();
                    for line in std::io::BufReader::new(conn).lines() {
                        let Ok(line) = line else { return };
                        let resp = if line.contains("Instance") {
                            Response::Error(crate::proto::ErrorCode::BadRequest("unknown".into()))
                        } else {
                            Response::Sessions(Vec::new())
                        };
                        let _ = writeln!(w, "{}", serde_json::to_string(&resp).unwrap());
                    }
                });
            }
        });
    }

    /// N1：用户第一次重启时，开着的界面连的是这个功能之前的旧后台，问开机
    /// 编号答不上来。重启后重连上新后台、答上来了——这也是换了后台，必须拦下。
    #[test]
    fn a_reconnect_from_an_old_daemon_to_a_new_one_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let sock = home.path().join("d.sock");
        start_old_daemon(&sock);
        let mut c = Client::connect(&sock).unwrap();
        c.guard_instance();
        assert!(matches!(c.call(Request::List), Ok(Response::Sessions(_))));
        // 同一个旧后台，断了重连：两次都答不上来，算没变，照常。
        c.conn = None;
        assert!(matches!(c.call(Request::List), Ok(Response::Sessions(_))));
        assert!(!c.take_new_daemon());

        std::fs::remove_file(&sock).unwrap();
        start_daemon(&sock);
        c.conn = None;
        assert!(c.call(Request::List).is_err(), "新后台上的第一句不能发出去");
        assert!(c.take_new_daemon());
        assert!(matches!(c.call(Request::List), Ok(Response::Sessions(_))));
    }

    /// 没打开看守的连接（CLI 用的）照旧：重连上谁就跟谁说话。
    #[test]
    fn without_the_guard_reconnects_are_transparent() {
        let home = tempfile::tempdir().unwrap();
        let sock = home.path().join("d.sock");
        start_daemon(&sock);
        let mut c = Client::connect(&sock).unwrap();
        forget_daemon(&sock);
        start_daemon(&sock);
        c.conn = None;
        assert!(matches!(c.call(Request::List), Ok(Response::Sessions(_))));
    }
}
