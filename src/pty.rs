use anyhow::Result;
use portable_pty::{Child, CommandBuilder, MasterPty, NativePtySystem, PtySize, PtySystem};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 起 agent 之前必须从继承来的环境里摘掉的标记。
///
/// 守护进程常常是从某个 agent 自己的会话里被拉起来的（用户在 Claude Code 里
/// 敲 `dct`），而它一活就是好几天。这些变量的意思是「你是某个 agent 会话的
/// 子进程」，传给一个全新的会话就是**假的**，而 CLI 会照着它改行为——实测
/// 表现是每个新会话顶上挂一句「Transcript saving is off」，聊天记录一条不存。
///
/// 只列这一类身份标记。凭据（`ANTHROPIC_API_KEY` 之流）和登录态一律不动：
/// 那是「agent 能不能干活」，跟「它以为自己是谁」是两回事。
///
/// 名单不是照着文档抄的，是**从一个真在跑的守护进程的环境块里读出来的**
/// ——它当时已经活了半天，手上攥着的正是下面这些。其中
/// `CLAUDE_CODE_MESSAGING_*` 那一对值得单说：它们是一条**还通着的**
/// 本地 IPC 管道加上进它的令牌，指回当初拉起守护进程的那个 Claude Code
/// 会话。传给一个新 agent 有两重错——身份是假的，而且白送出去一把它
/// 完全用不上的钥匙。摘掉它不属于「凭据不动」那一条：那条说的是**这个**
/// agent 自己干活要用的东西，这一对不是。
const INHERITED_SESSION_MARKERS: &[&str] = &[
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_PID",
];

/// 同样要摘掉的还有继承来的**显示假设**。来源和上面那组是同一个，东西不是
/// 同一件：那组说的是「你是谁」，这组说的是「你待的地方什么都显示不出来」。
///
/// Claude Code 给自己的每个子进程设 `NO_COLOR=1`，而守护进程常常正是从那里
/// 被拉起来的（用户在 Claude Code 里敲 `dct`），它一活好几天，这一个值就跟着
/// 传给之后每一个新会话。
///
/// 传过去是假的：agent 跑在 dct 自己开的 pty 里，那是一块真屏幕，颜色一路
/// 完整地到得了界面（`screen_spans` 三种色都保留：16 色、256 色、24 位真彩，
/// Windows 上穿过 ConPTY 也一样）。留着它，claude / codex 这些 CLI 会主动
/// 放弃上色，整个会话退成一片单色——**看上去像 dct 把颜色弄丢了，其实是
/// agent 压根没上色**。
///
/// 真想要不上色的 agent，在 profile 的 `env` 里把 `NO_COLOR` 显式写回去：
/// 摘除在前、profile 在后，写回来的那一份说了算（见 `spawn`）。
const INHERITED_DISPLAY_ASSUMPTIONS: &[&str] = &["NO_COLOR"];

/// 终端颜色。跟 vt100 的表示一一对应，额外实现序列化好走协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScreenColor {
    #[default]
    Default,
    Idx(u8),
    Rgb(u8, u8, u8),
}

impl From<vt100::Color> for ScreenColor {
    fn from(c: vt100::Color) -> Self {
        match c {
            vt100::Color::Default => ScreenColor::Default,
            vt100::Color::Idx(i) => ScreenColor::Idx(i),
            vt100::Color::Rgb(r, g, b) => ScreenColor::Rgb(r, g, b),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScreenStyle {
    pub fg: ScreenColor,
    pub bg: ScreenColor,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}

/// 一段样式相同的连续文字。按样式做游程合并，这样一屏通常只有几十个片段，
/// 而不是几千个 cell —— 走协议的开销才不会失控。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSpan {
    pub text: String,
    pub style: ScreenStyle,
}

/// 每个会话保留多少行滚出屏幕的内容。
///
/// 写死不做配置项：用户不该被问这个数字。vt100 0.16 的 `Cell` 正好 32
/// 字节（crate 自己拿 `const _: () = assert!(size_of::<Cell>() == 32)`
/// 钉死的，不是估的），120 列一行约 3.75 KB，2000 行满载约 7.5 MB/会话。
/// 底下是 `VecDeque`，按实际用量增长，2000 是天花板不是预分配——但
/// `vt100::Row::new` 是 `vec![Cell::new(); cols]`，一整行的 cell 一次性
/// 分配好，不是按字符数惰性长的，所以「按用量增长」说的是行数（有多少行
/// 曾经滚出过屏幕），不是每行占的字节数。
///
/// 停掉但没被 `prune` 的会话，parser（连带它这 2000 行上限的缓冲）会一直
/// 活着：`SessionManager::stop` 只杀子进程，`Session` 和它的 parser 要等
/// 有人显式调 `prune`，而这条路径没有自动触发者。所以一个「跑过一阵、
/// 已经停了、还没被清理」的会话，从这份滚屏加进来之前只占几十 KB（没有
/// 滚屏缓冲的年代），现在可能占到几 MB——这个代价是故意咽下去的：停掉的
/// 会话还能被附加进去回看它做过什么（`u` 回滚、`d` 看改动都要读这份历史），
/// 提前把它砍掉就是砍掉这个功能。写在这儿是为了不让下一个读到内存占用
/// 报表偏高的人凭空怀疑这是个泄漏。
pub const SCROLLBACK_ROWS: usize = 2000;

/// pty 层看到的滚动事实。
///
/// `agent_owns` 是整个滚屏设计的分流开关：agent 开了鼠标上报就说明它自己
/// 管视口（Claude Code 就是这样），滚轮该转发给它；没开就由 dct 滚自己的
/// 缓冲（codex、命令行）。这两个真实 agent 在「用不用备用屏」上正好相反，
/// 所以判据只能是鼠标，不能是备用屏。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollView {
    pub offset: usize,
    pub max: usize,
    pub agent_owns: bool,
    pub alt_screen: bool,
}

pub struct PtySession {
    parser: Arc<Mutex<vt100::Parser>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    alive: Arc<AtomicBool>,
    /// 这个会话的整棵进程树，Windows 上才有（见 `sys::job`）。
    ///
    /// 拿在手里而不是圈完就扔：`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 挂在
    /// 最后一个句柄上，扔掉等于当场把刚起来的会话杀了。
    job: Option<crate::sys::job::Job>,
    _master: Box<dyn MasterPty + Send>,
}

impl PtySession {
    pub fn spawn(
        cmd: &[String],
        env: &std::collections::BTreeMap<String, String>,
        cwd: &Path,
        rows: u16,
        cols: u16,
    ) -> Result<PtySession> {
        anyhow::ensure!(!cmd.is_empty(), "启动命令为空");

        // profile 里写的是「用户认得的名字」（`claude`），这里换成「这台机器上
        // 真正启动得起来的那条命令」。Unix 上这一步什么都不做；Windows 上它
        // 是 `claude` → `cmd.exe /c C:/.../claude.cmd` 那次翻译，少了它菜单上
        // 认得出的 agent 一个都起不来（见 `sys::shell::launch_argv`）。
        let cmd = crate::sys::shell::launch_argv(cmd);

        // `openpty` 在 macOS 上不能并发调。多线程同时调，底层那条
        // `posix_openpt`/`grantpt`/`ptsname` 链里有非线程安全的一环，偶发
        // 返回失败——实测 portable-pty 0.8.1、18 线程各 200 次共 3600 次调用
        // 失败 2 次；同样次数套上这把锁是 0 次。
        //
        // 这不是测试才碰得到的东西：daemon 起来时 `restore_last_sessions`
        // 一次恢复多个会话，走的就是并发 `openpty`。用户看到的是某个会话
        // 莫名其妙没起来，而下面那个 `map_err` 把底层原因丢了，报出去只有
        // 一句没头没尾的 `SpawnPty`。
        //
        // 锁的粒度就是 `openpty` 这一次调用本身，微秒级，不影响并发起会话。
        // 中毒了也照用（`into_inner`）：持锁的线程 panic 不会让这个 pty
        // 变得不能开，为它把整个进程的会话创建卡死才是更糟的结果。
        static OPENPTY: Mutex<()> = Mutex::new(());
        let pty = {
            let _guard = OPENPTY.lock().unwrap_or_else(|e| e.into_inner());
            NativePtySystem::default().openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
        }
        .map_err(|_| {
            crate::proto::coded(crate::proto::ErrorCode::OperationFailed(
                crate::proto::Operation::SpawnPty,
            ))
        })?;

        let mut builder = CommandBuilder::new(&cmd[0]);
        for a in &cmd[1..] {
            builder.arg(a);
        }
        builder.cwd(cwd);

        // 先摘掉「我正跑在别的 agent 会话里」这类标记和它顺带带来的显示假设，
        // 再加 profile 自己的环境（顺序不能反：profile 想显式设回某一个，
        // 得说了算）。
        for k in INHERITED_SESSION_MARKERS
            .iter()
            .chain(INHERITED_DISPLAY_ASSUMPTIONS)
        {
            builder.env_remove(k);
        }

        // 除上面那几个之外只加不减：不清空继承来的环境。ANTHROPIC_BASE_URL
        // 这类是覆盖上去的，但 PATH / HOME / 各家 CLI 自己的登录态都得留着，
        // 清了 agent 就起不来。
        for (k, v) in env {
            builder.env(k, v);
        }

        // 报码不报句子。命令确实在 PATH 上但起不来（权限不对、架构不匹配、
        // 脚本头写错），底层错误对非程序员没有意义——带上命令名就够，
        // 他至少知道该去修哪个。
        let child = pty.slave.spawn_command(builder).map_err(|_| {
            crate::proto::coded(crate::proto::ErrorCode::CannotStart(cmd[0].clone()))
        })?;

        // **紧接着 spawn 圈进 job**，中间不插任何别的事：那几微秒正是
        // `sys::job` 头里说的那道缝。拿不到 pid 说明子进程已经没了，那时候
        // 也没什么要圈的；圈不上（`None`）会话照常起，见 `Job::confine`。
        let job = child.process_id().and_then(crate::sys::job::Job::confine);

        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, SCROLLBACK_ROWS)));
        let writer = Arc::new(Mutex::new(pty.master.take_writer()?));
        let alive = Arc::new(AtomicBool::new(true));

        let mut reader = pty.master.try_clone_reader()?;
        let rp = parser.clone();
        let ra = alive.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    // 被信号打断不是「读完了」：照旧读下去。以前任何 Err 都当
                    // 结束，而这条线程一停，就再没人把 agent 的输出读走。
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                    Ok(n) => feed(&rp, &buf[..n]),
                }
            }
            ra.store(false, Ordering::SeqCst);
        });

        Ok(PtySession {
            parser,
            writer,
            child: Arc::new(Mutex::new(child)),
            alive,
            job,
            _master: pty.master,
        })
    }

    /// 跟着界面尺寸改 PTY 大小。不做这件事的话 agent 永远按初始宽度排版，
    /// 窗口再宽也只用得到左边那一块。vt100 解析器也要一起改，否则屏幕缓冲
    /// 和真实终端对不上。
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        if rows == 0 || cols == 0 {
            return Ok(());
        }
        self._master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut parser = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        if std::panic::catch_unwind(AssertUnwindSafe(|| resize_parser(&mut parser, rows, cols)))
            .is_err()
        {
            // 同 `feed`：画面丢了可以等 agent 重画，解析器坏着不行。
            *parser = vt100::Parser::new(rows, cols, SCROLLBACK_ROWS);
        }
        Ok(())
    }

    pub fn write(&self, data: &[u8]) -> Result<()> {
        let mut w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    /// agent 屏幕里光标所在的 (行, 列)，0 起算。没有它 TUI 只能显示一张死截图，
    /// 用户看不出自己打的字会落在哪。
    pub fn cursor(&self) -> (u16, u16) {
        self.parser
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .screen()
            .cursor_position()
    }

    /// agent 有没有把光标藏起来（`?25l`）。
    ///
    /// 干活中的 agent 基本都藏光标：Claude Code 画那个转圈的时候光标是关着
    /// 的，而 vt100 里那个坐标仍然跟着每一次重绘在满屏乱跑。dct 以前不问
    /// 这件事、每帧都把真实终端的光标按到那个坐标上，屏幕上就多出一个
    /// 到处蹦的方块——它不是 agent 画面的一部分，是 dct 自己画上去的。
    ///
    /// 跟 `cursor()` 分成两个方法而不是让它返回 `Option`：调用方是分开的
    /// 两件事（一个填坐标、一个决定画不画），而且 `cursor()` 的形状钉在
    /// `ScreenSnapshot` 和协议里，动它要连着改一串。
    pub fn cursor_hidden(&self) -> bool {
        self.parser
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .screen()
            .hide_cursor()
    }

    /// 带颜色和粗体等属性的整屏内容，一行一个 `Vec<ScreenSpan>`。
    /// 只传纯文本的话 agent 界面会变成单色，Claude Code 那种靠颜色区分的
    /// 输出基本没法看。
    pub fn screen_spans(&self) -> Vec<Vec<ScreenSpan>> {
        let parser = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        let screen = parser.screen();
        let (rows, cols) = screen.size();

        (0..rows)
            .map(|r| {
                let mut line: Vec<ScreenSpan> = Vec::new();
                for c in 0..cols {
                    let Some(cell) = screen.cell(r, c) else {
                        continue;
                    };
                    // 宽字符占两格，第二格是延续位，再输出一次会把整行推歪
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let text = cell.contents();
                    let text = if text.is_empty() {
                        " ".to_string()
                    } else {
                        text.to_string()
                    };
                    let style = ScreenStyle {
                        fg: cell.fgcolor().into(),
                        bg: cell.bgcolor().into(),
                        bold: cell.bold(),
                        italic: cell.italic(),
                        underline: cell.underline(),
                        inverse: cell.inverse(),
                    };
                    match line.last_mut() {
                        Some(last) if last.style == style => last.text.push_str(&text),
                        _ => line.push(ScreenSpan { text, style }),
                    }
                }
                line
            })
            .collect()
    }

    /// 屏幕上最后一行有内容的文字。看板靠它显示"这个 agent 此刻在干什么"——
    /// 只传一行，比整屏便宜得多，扫一眼全局时不需要完整画面。
    pub fn last_line(&self) -> String {
        self.live(|screen| {
            let (rows, _) = screen.size();
            (0..rows)
                .rev()
                .map(|r| screen.contents_between(r, 0, r + 1, 0))
                .find(|line| !line.trim().is_empty())
                .map(|line| line.trim().to_string())
                .unwrap_or_default()
        })
    }

    /// 程序此刻真正画着的那一屏，不管用户翻到了哪里。判断忙闲、等人、派活能不能
    /// 打字都要看它：看用户翻上去的那一屏，底栏不在里面，正忙的 codex 会被当成
    /// 空闲。看完把用户的位置放回去。
    fn live<T>(&self, read: impl FnOnce(&vt100::Screen) -> T) -> T {
        let mut parser = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        let at = parser.screen().scrollback();
        if at == 0 {
            return read(parser.screen());
        }
        parser.screen_mut().set_scrollback(0);
        let out = read(parser.screen());
        parser.screen_mut().set_scrollback(at);
        out
    }

    /// [`screen_text`](Self::screen_text) 的那一屏，但永远是最底下的。
    pub fn live_text(&self) -> String {
        self.live(|screen| screen.contents())
    }

    pub fn screen_text(&self) -> String {
        self.parser
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .screen()
            .contents()
    }

    pub fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        match self
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
        {
            Ok(Some(_)) => {
                self.alive.store(false, Ordering::SeqCst);
                false
            }
            Ok(None) => true,
            Err(_) => {
                // 子进程已经被回收（比如已经 wait 过一次），try_wait 会报错
                // 而不是返回 Ok(Some(_))：这种情况也必须判定为已死，不能默认存活。
                self.alive.store(false, Ordering::SeqCst);
                false
            }
        }
    }

    pub fn kill(&mut self) -> Result<()> {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        // portable-pty 在 unix 上的 kill() 先发 SIGHUP 并给约 200ms 宽限期
        // 自行退出被回收；超时后退化为 SIGKILL，这条路径不会再 wait()。
        // 因此这里必须显式 wait 一次，否则子进程会变成僵尸。
        let _ = child.kill();
        reap(&mut **child, self.master_fd());
        drop(child);
        // **直接子进程死了不等于这个会话死了。** Windows 上我们 spawn 的是
        // `cmd.exe /c ...\claude.CMD`，真正的 agent 是它的孩子，上面那一下
        // 打不到（实测：`dct kill` 报了「已杀」，`claude.exe` 还活着）。
        // 放在 `child.kill()` **之后**是为了不吃掉那 200ms 宽限期——先让
        // agent 有机会自己收尾，收完再扫一遍剩下的。
        self.sweep();
        self.alive.store(false, Ordering::SeqCst);
        Ok(())
    }

    #[cfg(unix)]
    fn master_fd(&self) -> Option<i32> {
        self._master.as_raw_fd()
    }

    #[cfg(not(unix))]
    fn master_fd(&self) -> Option<i32> {
        None
    }

    /// 把整棵进程树扫掉。Unix 上是空操作（那边靠 pty 的进程组，见
    /// `sys::job`），所以它不是 `kill()` 的替代品，是它的补充。
    fn sweep(&self) {
        if let Some(job) = &self.job {
            job.terminate();
        }
    }

    /// 立刻 SIGKILL，不给宽限期。
    ///
    /// 跟 `kill()` 的差别只有那 200ms：`kill()` 走 portable-pty 的
    /// SIGHUP → 约 200ms → SIGKILL，好让 agent 有机会自己收尾（存盘、
    /// 恢复终端）。这条路给的是「敲了 stop 它还赖着不走」时的下一步，
    /// 那时候再等一次同样的 200ms 只是重复一遍已经失败过的事。
    ///
    /// **wait 一次是必须的**，跟 `kill()` 同一个理由：SIGKILL 之后不收尸
    /// 就留一个僵尸，而守护进程一活就是好几天。
    ///
    /// 拿不到 pid（子进程已经没了）不算失败：目标状态就是「它不在了」，
    /// 而它确实不在了。照样 wait 一次把可能存在的尸体收掉。
    pub fn kill_now(&mut self) -> Result<()> {
        // 这条路的意思就是「一次都别等」，所以整棵树先一起打掉，再走下面
        // 那一下 + 收尸。顺序跟 `kill()` 相反，理由也正相反。
        self.sweep();
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pid) = child.process_id() {
            // pid 来自我们自己 spawn 的子进程，最坏情况是它已经退出、这一下
            // 打在一个不存在的进程上（Unix 返回 ESRCH，Windows 拿不到句柄），
            // 两边都是无害的空操作，下面的 wait 照样把尸体收掉。
            crate::sys::proc::hard_kill(pid);
        }
        reap(&mut **child, self.master_fd());
        drop(child);
        self.alive.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// 这个终端此刻是不是「按一个键收一个键」的样子（agent 已经接管了键盘）。
    ///
    /// agent 刚起来、还没把终端切到它自己的模式之前，终端还是「一行一行收」的：
    /// 这时打进去的回车会被换成换行，字攒在终端里等 agent 来读——读到时
    /// 回车已经变了样（codex 把它当成「换行」而不是「发送」），或者干脆被
    /// agent 启动时清掉。所以 dct 替用户打字之前要先看这一眼。
    ///
    /// Unix 上看终端的 ICANON 位（主端查到的就是从端的设置，macOS、Linux 都
    /// 实测过，见下面的测试）。问不到（没有 fd、调用失败）和 Windows（ConPTY
    /// 没有这回事）一律答「是」：只剩时间那条规矩兜着，不会因此永远不打。
    pub fn accepts_keys(&self) -> bool {
        #[cfg(unix)]
        {
            let Some(fd) = self._master.as_raw_fd() else {
                return true;
            };
            // SAFETY: `termios` 是纯数据结构，全零是合法初值；`fd` 来自我们
            // 自己持有的主端，活得比这次调用长。
            let mut t: libc::termios = unsafe { std::mem::zeroed() };
            if unsafe { libc::tcgetattr(fd, &mut t) } != 0 {
                return true;
            }
            t.c_lflag & libc::ICANON == 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    pub fn process_id(&self) -> Option<u32> {
        self.child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .process_id()
    }

    /// 滚动并返回滚完之后的状态。正数往上翻进历史，负数往下。
    ///
    /// 钳位交给 vt100 自己做（`grid.rs:183-185` 会 `.min(scrollback.len())`），
    /// 我们只负责别让 i32 加法溢出。
    pub fn scroll_by(&self, rows: i32) -> ScrollView {
        let mut parser = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        // 顺序不能反：probe_max 会把偏移拨到顶当副作用（见它自己的文档），
        // 先读 cur 再 probe_max，不然 cur 读到的永远是上一次探测剩下的
        // max，而不是调用方真正的当前位置——增量滚动会变成每次都跳到顶。
        let cur = parser.screen().scrollback();
        let max = probe_max(&mut parser);
        let target = if rows >= 0 {
            cur.saturating_add(rows as usize)
        } else {
            cur.saturating_sub(rows.unsigned_abs() as usize)
        };
        parser.screen_mut().set_scrollback(target.min(max));
        view_of(&parser, max)
    }

    pub fn scroll_to_bottom(&self) -> ScrollView {
        let mut parser = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        // probe_max 会把偏移推到顶，所以归零必须在它之后
        let max = probe_max(&mut parser);
        parser.screen_mut().set_scrollback(0);
        view_of(&parser, max)
    }

    pub fn scroll_state(&self) -> ScrollView {
        let mut parser = self.parser.lock().unwrap_or_else(|e| e.into_inner());
        let cur = parser.screen().scrollback();
        let max = probe_max(&mut parser);
        parser.screen_mut().set_scrollback(cur);
        view_of(&parser, max)
    }

    /// 把鼠标事件按 agent 当前的模式写进 PTY。它不收鼠标就什么都不做——
    /// 这是正常情况，不是错误。
    pub fn write_mouse(&self, ev: crate::proto::MouseForward) -> Result<()> {
        let bytes = {
            let parser = self.parser.lock().unwrap_or_else(|e| e.into_inner());
            let screen = parser.screen();
            encode_mouse(
                screen.mouse_protocol_mode(),
                screen.mouse_protocol_encoding(),
                &ev,
            )
        };
        // 锁在上面那个块结束时就放掉了，`self.write()` 拿的是另一把锁。
        // 同时握两把是死锁的开始，这个仓库在 `create()` 上已经吃过一次
        // 「持锁做慢操作」的亏，别在这里重犯。
        match bytes {
            Some(b) => self.write(&b),
            None => Ok(()),
        }
    }
}

/// 把一个鼠标事件编码成 agent 当前订阅的那种格式。
///
/// `None` 表示「什么都别发」，有三种情况：agent 根本没开鼠标上报；
/// 它只订阅了按下（X10）而这是个抬起；坐标大到默认编码装不下。
/// 三种都是「发出去比不发更糟」——agent 会收到它没订阅的东西，
/// 或者一个指向别处的坐标。
pub fn encode_mouse(
    mode: vt100::MouseProtocolMode,
    enc: vt100::MouseProtocolEncoding,
    ev: &crate::proto::MouseForward,
) -> Option<Vec<u8>> {
    use crate::proto::MouseForwardKind as K;
    use vt100::MouseProtocolMode as M;

    if mode == M::None {
        return None;
    }
    let is_release = matches!(ev.kind, K::Release(_));
    if is_release && mode == M::Press {
        return None;
    }

    // 硬件按钮/滚轮方向对应的按钮号。
    let raw_button = match ev.kind {
        K::WheelUp => 64,
        K::WheelDown => 65,
        K::Press(b) | K::Release(b) => u32::from(b),
    };
    let mut modifiers = 0;
    if ev.shift {
        modifiers += 4;
    }
    if ev.alt {
        modifiers += 8;
    }
    if ev.ctrl {
        modifiers += 16;
    }

    // SGR 在 release 时照实发按钮号——这也是 SGR 存在的理由之一：legacy
    // 协议做不到。legacy 协议（Default/Utf8）的 Cb/Cx/Cy 结构里没有「哪个
    // 按钮松开了」这回事，xterm 规定 release 一律用哨兵值 3；重用按钮号
    // 会让 agent 把「松开」读成「同一个按钮又按了一次」，拖拽/选区状态
    // 就跟着错位——这正是本函数文档说的「发出去比不发更糟」，只是这次
    // 错的是事件类型而不是坐标。两种编码的按钮号分开算，别混用。
    let sgr_button = raw_button + modifiers;
    let legacy_button = (if is_release { 3 } else { raw_button }) + modifiers;

    // 终端协议的坐标是 1 起算的，我们内部是 0 起算的
    let col = u32::from(ev.col) + 1;
    let row = u32::from(ev.row) + 1;

    match enc {
        vt100::MouseProtocolEncoding::Sgr => {
            let end = if is_release { 'm' } else { 'M' };
            Some(format!("\x1b[<{sgr_button};{col};{row}{end}").into_bytes())
        }
        vt100::MouseProtocolEncoding::Utf8 => {
            // ?1005 把 32+值 当 Unicode 码点、按 UTF-8 编码，不是原始字节——
            // 值一旦到 128 就跨进两字节范围（0x80..=0x7FF）。照 Default 那样
            // 直接吐单字节，只要列号 >= 96（32+97=129）就会吐出一个不合法
            // 的独立字节，把 agent 之后的整段解析都带崩，不只是这一次
            // 事件坐标读错。
            //
            // 两字节 UTF-8 能装下的最大码点是 0x7FF（2047），减掉固定加的
            // 32，单个值最大能到 2015——这也是 xterm 文档里「行列最大到
            // 2015」的来历。超过就装不下，宁可不发。
            const UTF8_MOUSE_MAX: u32 = 2015;
            if legacy_button > UTF8_MOUSE_MAX || col > UTF8_MOUSE_MAX || row > UTF8_MOUSE_MAX {
                return None;
            }
            let mut s = String::from("\x1b[M");
            s.push(char::from_u32(32 + legacy_button)?);
            s.push(char::from_u32(32 + col)?);
            s.push(char::from_u32(32 + row)?);
            Some(s.into_bytes())
        }
        vt100::MouseProtocolEncoding::Default => {
            // 单字节形式一个值最多编到 255（= 32+223），也就是值本身不能
            // 超过 223；发一个装不下的坐标比不发更糟，agent 会以为你点在
            // 别处。
            let b = 32u32.checked_add(legacy_button)?;
            let c = 32u32.checked_add(col)?;
            let r = 32u32.checked_add(row)?;
            if b > 255 || c > 255 || r > 255 {
                return None;
            }
            Some(vec![0x1b, b'[', b'M', b as u8, c as u8, r as u8])
        }
    }
}

/// 把解析器的画面改成新尺寸。**变矮的时候先把内容往上顶**，顶到该留的
/// 最后一行正好落在新画面的底边上，再交给 `set_size`。
///
/// 不这么做的话，`set_size` 变矮就是 `rows.resize()`：从**下面**截，截掉的
/// 行连滚屏历史都不进（vt100 0.16 `grid.rs`）。真终端变矮是把**上面**的行
/// 推进历史、保住光标那一头——而 agent 的输入框恰恰住在最下面那几行。
/// 于是每一次「窗口变矮一格」都在悄悄删掉 Claude Code 的输入框，屏幕上
/// 剩下一片正文、一个字都打不进去，用户还以为是 agent 卡了（这个形状的
/// 事故已经真的发生过：`dct ps` 里那个会话的最后一行是正文，别的会话是
/// 「⏵⏵ bypass permissions…」那条状态行）。
///
/// 更糟的是它连累了 agent 的下一次重绘：Ink（Claude Code 的渲染层）擦上
/// 一帧的办法是「按上一帧画了多少行把光标往上抬」，dct 这边已经把那些行
/// 删了、还顺手把光标夹上去了，这一抬就抬错位置，重画落在别的行上——
/// 截图里那段重复出现的正文就是这么来的。
///
/// 顶多少行由**锚**决定：光标行和最后一个非空行里靠下的那个。真终端只看
/// 光标，这里多看一眼最后一行内容，因为 agent 藏着光标满屏重绘的时候
/// （Claude Code 转圈时就是），光标可能正停在画面上方，只看它就又把底下
/// 的输入框删了。多顶出来的那几行进的是滚屏历史，翻得回来，不会丢。
///
/// 备用屏上不顶：那边没有滚屏历史，整屏本来就归 agent 自己重画，顶一下
/// 只会把它画的东西挪歪。设了滚动区（DECSTBM）的主屏也会被这一顶挪歪，
/// 但那是全屏 TUI 的做法，而全屏 TUI 都在备用屏上，上面那一条已经把它们
/// 挡在外面了。
/// 宽度变了就按新宽度**重新折行**，而不是让 vt100 把超出去的格子扔掉。
///
/// `vt100` 0.16 的 `set_size` 在宽度一变时做两件事（`grid.rs:66-80`）：
///
/// 1. 把所有行的 `wrapped` 标记清空 —— 「这一行还没完」的信息就没了；
/// 2. 逐行 `row.resize(cols)`，变窄时右边超出的格子**直接扔掉**。
///
/// 合起来是：一条折了行的长行会被从中间截断，而**屏幕上一点看不出来**——
/// 剩下的部分照样是一行像模像样的文字。2026-09-09 真出过事：Claude Code
/// 登录印的那条 450 字符 OAuth URL，在浏览器窗口变窄之后少了 10 个字符，
/// 拷出来打开只会得到一个含义不明的登录失败，没人猜得到是改过窗口大小。
///
/// 做法是把当前这一屏按**逻辑行**（连着 `wrapped` 的若干物理行算一条）重新
/// 喂一遍：逻辑行之间发一个换行，一条逻辑行内部什么都不发，让它按新宽度自己
/// 折回去。
///
/// **全程不发绝对光标定位**，这是这段代码唯一的关键点。`contents_formatted`
/// 那种按行发 CUP 的输出在这里是错的：变窄之后逻辑行会变高，后面那些行的
/// 定位就打在已经被前一条占掉的行上，糊成一团。
///
/// 不动的两处：备用屏（归 agent 自己重画，而且没有滚屏历史，重放只会把它画
/// 的东西挪歪），以及已经滚进历史的行（vt100 的历史保持原宽度，这里够不着，
/// 所以**已经滚上去的长行仍然是截断的** —— 这是本函数的已知边界）。
fn reflow_to_width(parser: &mut vt100::Parser, cols: u16) {
    let (rows, old_cols) = parser.screen().size();
    if cols == 0 || cols == old_cols || rows == 0 || parser.screen().alternate_screen() {
        return;
    }

    let Some(plan) = plan_reflow(parser.screen(), old_cols) else {
        return; // 整屏是空的，没什么可搬的
    };

    parser.screen_mut().set_size(rows, cols);
    parser.process(&plan.bytes);

    // 光标落点自己算。上面那一遍重放结束时光标停在**内容末尾**，而它原来
    // 未必在那儿（agent 满屏重绘时常把光标停在上方）。
    if let Some((row, col)) = cursor_after_reflow(parser.screen(), &plan, cols) {
        parser.process(format!("\x1b[{};{}H", row + 1, col + 1).as_bytes());
    }
}

/// 重放计划：要喂进去的字节，加上光标原来落在第几条逻辑行、行内第几个格子。
struct Reflow {
    bytes: Vec<u8>,
    /// 一共几条逻辑行（含滚出去的）。
    lines: usize,
    /// 光标所在的逻辑行下标，和它在那条逻辑行里的偏移。
    cursor: Option<(usize, usize)>,
}

/// 把这一屏拆成逻辑行，编成一段「不含任何绝对定位」的字节流。
fn plan_reflow(screen: &vt100::Screen, old_cols: u16) -> Option<Reflow> {
    let (rows, _) = screen.size();
    // 底下那一片空行不要 —— 照着发换行会把内容顶出屏幕。
    let last_used = (0..rows)
        .rev()
        .find(|&r| !screen.contents_between(r, 0, r + 1, 0).trim().is_empty())?;
    let (cur_row, cur_col) = screen.cursor_position();

    // 从干净的一屏、从左上角开始重放。不清的话这一段会接在原内容后面
    // 写出去，等于把整屏又抄了一遍。`[2J` 在 vt100 里只清行、不往
    // 滚屏历史里推（`grid.rs:455`），所以历史不会被这一下污染。
    let mut out: Vec<u8> = b"[m[H[2J".to_vec();
    let mut sgr = Sgr::default();
    let mut cursor = None;
    let mut lines = 0usize;
    let mut r = 0u16;
    while r <= last_used {
        if lines > 0 {
            out.extend_from_slice(b"\r\n");
        }
        let mut offset = 0usize;
        loop {
            let wrapped = screen.row_wrapped(r) && r < last_used;
            // 折行的中间行是满的，末行要把右边的空白削掉：不削的话那串空格
            // 到了窄屏上会自己折出几行空行来。
            let width = if wrapped { old_cols } else { used_width(screen, r, old_cols) };
            if r == cur_row {
                cursor = Some((lines, offset + usize::from(cur_col.min(width))));
            }
            offset += usize::from(width);
            write_row_cells(&mut out, screen, r, width, &mut sgr);
            if wrapped {
                r += 1;
            } else {
                break;
            }
        }
        lines += 1;
        r += 1;
    }
    if sgr != Sgr::default() {
        out.extend_from_slice(b"\x1b[m");
    }
    Some(Reflow { bytes: out, lines, cursor })
}

/// 这一行右边削掉空白之后还剩几格。
fn used_width(screen: &vt100::Screen, row: u16, cols: u16) -> u16 {
    (0..cols)
        .rev()
        .find(|&c| screen.cell(row, c).is_some_and(vt100::Cell::has_contents))
        .map_or(0, |c| c + 1)
}

/// 重放之后光标该停哪儿。`None` = 不用管，自然落点就是对的。
///
/// 逻辑行的顺序在重放前后是一样的，只是前面若干条可能已经滚出屏幕，所以
/// 「原来的第 L 条」对应现在可见的第 `L - (总数 - 可见条数)` 条。
fn cursor_after_reflow(screen: &vt100::Screen, plan: &Reflow, cols: u16) -> Option<(u16, u16)> {
    let (line, offset) = plan.cursor?;
    let (rows, _) = screen.size();
    let starts: Vec<u16> = logical_line_starts(screen, rows);
    let scrolled_off = plan.lines.checked_sub(starts.len())?;
    let start = starts.get(line.checked_sub(scrolled_off)?)?;
    let row = start.saturating_add((offset / usize::from(cols)) as u16);
    let col = (offset % usize::from(cols)) as u16;
    (row < rows).then(|| (row, col.min(cols - 1)))
}

/// 每条逻辑行在这一屏上是从第几行开始的。
fn logical_line_starts(screen: &vt100::Screen, rows: u16) -> Vec<u16> {
    let mut starts = Vec::new();
    let mut r = 0u16;
    while r < rows {
        starts.push(r);
        while screen.row_wrapped(r) && r + 1 < rows {
            r += 1;
        }
        r += 1;
    }
    starts
}

/// 一行里前 `width` 个格子，带上属性变化。
fn write_row_cells(out: &mut Vec<u8>, screen: &vt100::Screen, row: u16, width: u16, sgr: &mut Sgr) {
    let mut c = 0u16;
    while c < width {
        let Some(cell) = screen.cell(row, c) else { break };
        if cell.is_wide_continuation() {
            c += 1;
            continue;
        }
        let want = Sgr::of(cell);
        if want != *sgr {
            want.write(out);
            *sgr = want;
        }
        let text = cell.contents();
        if text.is_empty() {
            out.push(b' ');
        } else {
            out.extend_from_slice(text.as_bytes());
        }
        c += if cell.is_wide() { 2 } else { 1 };
    }
}

/// 一个格子的显示属性。**变了就整套重发**（先 `\x1b[m` 再把该开的全开）：
/// 比逐项算差量长几个字节，但不可能算错，而重排一屏的字节数无关紧要。
#[derive(Clone, Copy, PartialEq, Default)]
struct Sgr {
    fg: vt100::Color,
    bg: vt100::Color,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    inverse: bool,
}

impl Sgr {
    fn of(cell: &vt100::Cell) -> Self {
        Self {
            fg: cell.fgcolor(),
            bg: cell.bgcolor(),
            bold: cell.bold(),
            dim: cell.dim(),
            italic: cell.italic(),
            underline: cell.underline(),
            inverse: cell.inverse(),
        }
    }

    fn write(self, out: &mut Vec<u8>) {
        let mut p: Vec<String> = vec!["0".into()];
        if self.bold {
            p.push("1".into());
        }
        if self.dim {
            p.push("2".into());
        }
        if self.italic {
            p.push("3".into());
        }
        if self.underline {
            p.push("4".into());
        }
        if self.inverse {
            p.push("7".into());
        }
        color_params(&mut p, self.fg, false);
        color_params(&mut p, self.bg, true);
        out.extend_from_slice(format!("\x1b[{}m", p.join(";")).as_bytes());
    }
}

fn color_params(p: &mut Vec<String>, color: vt100::Color, background: bool) {
    let base = if background { 40 } else { 30 };
    match color {
        vt100::Color::Default => {}
        vt100::Color::Idx(i @ 0..=7) => p.push((base + u16::from(i)).to_string()),
        vt100::Color::Idx(i @ 8..=15) => p.push((base + 60 + u16::from(i - 8)).to_string()),
        vt100::Color::Idx(i) => p.push(format!("{};5;{i}", base + 8)),
        vt100::Color::Rgb(r, g, b) => p.push(format!("{};2;{r};{g};{b}", base + 8)),
    }
}

/// 收尸要等多久。超过就不等了，见 `reap`。
const REAP_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// 杀了之后收尸，**但不无限等**。
///
/// 调用方手里攥着会话锁（`SessionManager::kill` 在 `with_session` 里调
/// `kill_now`），而看板每 150ms 就要走一遍所有会话锁。以前这里是一个
/// 不带期限的 `wait()`：2026-12-09 杀一个读线程已经死掉的 codex 会话，
/// codex 退出时关终端要等输出排空，没人读，于是它永远退不完，`wait4`
/// 永远不回来，整个守护进程跟着卡住，所有会话都连不上。
///
/// 所以边等边把还没读走的输出倒掉（反正正在杀）。到期还没退就放手：留一个僵尸，下次 `is_alive` 的
/// `try_wait` 会把它收掉；一个暂时的僵尸比一个卡死的守护进程好得多。
fn reap(child: &mut (dyn Child + Send + Sync), master_fd: Option<i32>) {
    let deadline = std::time::Instant::now() + REAP_WAIT;
    loop {
        match child.try_wait() {
            Ok(None) => {}
            // 退了，或者已经被别处收过（try_wait 报错）：都算收完。
            Ok(Some(_)) | Err(_) => return,
        }
        if std::time::Instant::now() >= deadline {
            return;
        }
        discard_pending_output(master_fd);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// 把终端里积着、还没人读走的输出倒掉。一下都不阻塞。
///
/// 用 `tcflush` 而不是自己去 `read`：读线程还活着时，「poll 说有、我再去读」
/// 之间可能被它抢先读空，那一下 `read` 就会阻塞——正是这里要消灭的东西。
/// 主从两端共用同一份终端队列，在主端上冲掉 = 在从端上冲掉；2026-12-09
/// 卡死的那次就是在从端上 `tcflush(TCOFLUSH)` 解开的。两个方向一起冲
/// （`TCIOFLUSH`）：正在杀的会话，没打进去的键也不要了。
#[cfg(unix)]
fn discard_pending_output(master_fd: Option<i32>) {
    if let Some(fd) = master_fd {
        // SAFETY: `fd` 是我们自己持有的主端；失败了就是没冲成，照旧按期限放手。
        unsafe {
            libc::tcflush(fd, libc::TCIOFLUSH);
        }
    }
}

#[cfg(not(unix))]
fn discard_pending_output(_master_fd: Option<i32>) {}

/// 把 agent 的一段输出喂给解析器。**解析器 panic 了也绝不让读线程跟着死。**
///
/// vt100 0.16.2 在「改过尺寸 + 宽字符」之后会 panic（最小复现：写「文字」、
/// `set_size(14, 3)`、再写「xy」，`screen.rs:870` 的 unwrap）。以前这一下会
/// 带走读线程：没人再读 PTY，agent 卡在往终端写字上，界面冻住、改尺寸也不
/// 重画；`alive` 又没被置 false，看板上它还是「空闲」。2026-12-09 codex
/// 会话两次这样冻住。
///
/// 所以 panic 之后换一个同尺寸的新解析器，接着读。代价是这一屏的内容和历史
/// 丢了，agent 下一次重画就回来；比整个会话死掉好得多。panic 本身由守护
/// 进程的 panic hook 记进 sessions.log（见 `daemon::log_panics`）。
fn feed(parser: &Mutex<vt100::Parser>, bytes: &[u8]) {
    let mut p = parser.lock().unwrap_or_else(|e| e.into_inner());
    if std::panic::catch_unwind(AssertUnwindSafe(|| p.process(bytes))).is_err() {
        let (rows, cols) = p.screen().size();
        *p = vt100::Parser::new(rows, cols, SCROLLBACK_ROWS);
    }
}

fn resize_parser(parser: &mut vt100::Parser, rows: u16, cols: u16) {
    // 先回到底部再量。`contents_between` 读的是**翻到哪儿就算哪儿**的那一屏
    // （`visible_rows`），而 `set_size` 动的永远是当前这一屏——用户正翻在
    // 半空中时改尺寸，锚就会量到几十行之前的内容上。调用方（
    // `SessionManager::resize`）事后也要归零（按新宽度重排之后偏移指的
    // 已经不是同一行了），这里提前一步，量的和改的才是同一批行。
    parser.screen_mut().set_scrollback(0);
    // **先重排宽度，再处理高度。** 顺序不能反：重排是照着「当前这一屏」算
    // 的，高度那一步会把内容往上顶、把行推进历史，先做的话重排就够不着被
    // 顶上去的那几行了。反过来则互不干扰——重排只动可见区，不改行数。
    reflow_to_width(parser, cols);
    if let Some(k) = rows_to_lift(parser.screen(), rows) {
        let (cur_row, cur_col) = parser.screen().cursor_position();
        // `\x1b[{k}S`（SU）只搬内容不动光标，所以光标要自己跟着往上走
        // 同样的 k 行——不补这一步，`set_size` 只会把它夹到新的底边上，
        // 而「夹到底边」正好是锚比光标更靠下时的错答案。
        let row = cur_row.saturating_sub(k) + 1;
        let col = cur_col + 1;
        parser.process(format!("\x1b[{k}S\x1b[{row};{col}H").as_bytes());
    }
    parser.screen_mut().set_size(rows, cols);
}

/// 变矮之前要把画面往上顶几行。`None` = 一行都不用顶。
fn rows_to_lift(screen: &vt100::Screen, new_rows: u16) -> Option<u16> {
    if screen.alternate_screen() || new_rows == 0 {
        return None;
    }
    let (old_rows, _) = screen.size();
    if new_rows >= old_rows {
        return None;
    }
    let last_used = (0..old_rows)
        .rev()
        .find(|&r| !screen.contents_between(r, 0, r + 1, 0).trim().is_empty());
    let (cur_row, _) = screen.cursor_position();
    let anchor = cur_row.max(last_used.unwrap_or(0));
    let k = anchor.saturating_sub(new_rows - 1);
    (k > 0).then_some(k)
}

/// vt100 不公开「现在攒了多少行历史」。但 `set_scrollback` 内部会
/// `.min(scrollback.len())` 钳一次，所以设一个大得离谱的值再读回来，
/// 读到的就是真实上限。三次字段写，不分配不拷贝。
///
/// **调用方负责把偏移放回去**——这个函数会改变它。
fn probe_max(parser: &mut vt100::Parser) -> usize {
    parser.screen_mut().set_scrollback(usize::MAX);
    parser.screen().scrollback()
}

fn view_of(parser: &vt100::Parser, max: usize) -> ScrollView {
    let screen = parser.screen();
    ScrollView {
        offset: screen.scrollback(),
        max,
        agent_owns: screen.mouse_protocol_mode() != vt100::MouseProtocolMode::None,
        alt_screen: screen.alternate_screen(),
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        // 会话被丢弃时必须回收子进程，否则常驻的守护进程每关一个
        // 会话就会留一个僵尸，直到进程重启才被清空。Drop 里不能 panic，
        // 所有错误都吞掉。
        let _ = self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    /// 主端上查到的 ICANON 跟着从端走：agent 把终端切成 raw 之后才算
    /// 「接得住按键」，一直停在行模式的进程不算。macOS 上实测过。
    #[test]
    #[cfg(unix)]
    fn accepts_keys_follows_the_programs_terminal_mode() {
        let env = std::collections::BTreeMap::new();
        let cwd = std::env::temp_dir();
        let line = PtySession::spawn(&["sleep".to_string(), "5".to_string()], &env, &cwd, 24, 80)
            .unwrap();
        let raw = PtySession::spawn(
            &[
                "sh".to_string(),
                "-c".to_string(),
                "stty raw -echo; echo READY; sleep 5".to_string(),
            ],
            &env,
            &cwd,
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&raw, "READY"));
        sleep(Duration::from_millis(100));
        assert!(!line.accepts_keys(), "还在行模式的终端不该算接得住按键");
        assert!(raw.accepts_keys(), "切成 raw 之后应该算接得住按键");
    }

    fn wait_for(p: &PtySession, needle: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if p.screen_text().contains(needle) {
                return true;
            }
            sleep(Duration::from_millis(50));
        }
        false
    }

    /// 造一块画满 `rows` 行的画面：第 r 行写 `line{r}`，光标停在最后一行。
    /// 这正是 agent 闲着的样子——最后那几行是它的输入框。
    fn filled(rows: u16, cols: u16) -> vt100::Parser {
        let mut p = vt100::Parser::new(rows, cols, SCROLLBACK_ROWS);
        let mut s = String::new();
        for r in 0..rows {
            if r > 0 {
                s.push_str("\r\n");
            }
            s.push_str(&format!("line{r}"));
        }
        p.process(s.as_bytes());
        p
    }

    /// 变矮不许吃掉画面底下那几行——agent 的输入框就在那儿。改动前
    /// `set_size` 直接从下面截，line8/line9 连滚屏历史都进不去，用户看到
    /// 的是一屏正文加一个打不进字的会话。
    #[test]
    fn shrinking_keeps_the_bottom_of_the_screen_where_the_input_box_lives() {
        let mut p = filled(10, 20);

        resize_parser(&mut p, 8, 20);

        let seen = p.screen().contents();
        assert!(
            seen.contains("line9") && seen.contains("line8"),
            "底下两行被吃掉了：\n{seen}"
        );
        assert!(!seen.contains("line0"), "顶上那两行该进历史了：\n{seen}");
        assert_eq!(p.screen().size(), (8, 20));
    }

    /// 顶上去的行进的是滚屏历史，翻得回来——不是被删掉。
    #[test]
    fn the_rows_lifted_off_the_top_go_into_the_scrollback() {
        let mut p = filled(10, 20);

        resize_parser(&mut p, 8, 20);
        p.screen_mut().set_scrollback(2);

        assert!(
            p.screen().contents().contains("line0"),
            "翻回去应该还看得见 line0"
        );
    }

    /// 光标要跟着内容一起往上走。它是 agent「我打的字落在哪」的唯一坐标，
    /// 也是 Ink 擦上一帧的参照点——错一行，下一次重绘就画在别的行上。
    #[test]
    fn the_cursor_rides_along_with_the_content_it_was_sitting_on() {
        let mut p = filled(10, 20);
        assert_eq!(p.screen().cursor_position().0, 9);

        resize_parser(&mut p, 8, 20);

        let (row, _) = p.screen().cursor_position();
        assert_eq!(row, 7, "光标该停在新画面的底边上，也就是它原来那一行");
        assert!(
            p.screen()
                .contents_between(row, 0, row + 1, 0)
                .contains("line9"),
            "光标底下该还是它原来坐着的那一行"
        );
    }

    /// agent 转圈的时候光标常常停在画面上方（Claude Code 藏起光标满屏
    /// 重绘就是这样）。只看光标的话，底下那几行照样被截掉——所以锚要取
    /// 「光标行」和「最后一个非空行」里靠下的那个。
    #[test]
    fn a_cursor_parked_up_top_does_not_license_eating_the_rows_below_it() {
        let mut p = filled(10, 20);
        p.process(b"\x1b[1;1H"); // 光标回到第一行，内容不动

        resize_parser(&mut p, 8, 20);

        let seen = p.screen().contents();
        assert!(seen.contains("line9"), "底下那行还是被吃了：\n{seen}");
    }

    /// 备用屏上不顶：那边没有滚屏历史，整屏归 agent 自己重画。
    #[test]
    fn the_alternate_screen_is_left_alone() {
        let mut p = vt100::Parser::new(10, 20, SCROLLBACK_ROWS);
        p.process(b"\x1b[?1049h");
        assert!(p.screen().alternate_screen());

        assert_eq!(rows_to_lift(p.screen(), 8), None);
    }

    /// 变高、尺寸没变、以及底下本来就空着的时候，一行都不用顶。
    #[test]
    fn nothing_is_lifted_when_there_is_nothing_to_save() {
        let p = filled(10, 20);
        assert_eq!(rows_to_lift(p.screen(), 12), None, "变高不用顶");
        assert_eq!(rows_to_lift(p.screen(), 10), None, "尺寸没变不用顶");

        let mut empty = vt100::Parser::new(10, 20, SCROLLBACK_ROWS);
        empty.process(b"line0");
        assert_eq!(rows_to_lift(empty.screen(), 8), None, "底下空着不用顶");
    }

    /// 一条折了行的长行，在终端**变窄**之后不许丢字符。
    ///
    /// vt100 0.16 的 `set_size` 变窄就是逐行 `row.resize(cols)`，右边超出的
    /// 格子直接扔掉；再加上它在宽度一变就把所有 `wrapped` 标记清空
    /// （`grid.rs:66`），一条折行的长行会被从中间截断，而**屏幕上完全看不
    /// 出来**——剩下的部分照样是一行正常的文字。
    #[test]
    fn narrowing_does_not_eat_the_tail_of_a_wrapped_line() {
        let mut p = vt100::Parser::new(4, 20, SCROLLBACK_ROWS);
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        p.process(long.as_bytes());

        resize_parser(&mut p, 4, 15);

        let seen: String = p.screen().contents().lines().collect();
        assert!(
            seen.contains(long),
            "变窄之后丢了字符——屏幕上看不出来，但内容已经不是原来那条了：
{seen}"
        );
    }

    /// 变**宽**也不许把一条折行的长行拆成两条独立的行。
    ///
    /// `set_size` 一律清 `wrapped`，于是「这一行还没完」的信息没了：拷出来
    /// 会在折行处多一个换行，粘到别处就是两截。
    #[test]
    fn widening_keeps_a_wrapped_line_in_one_piece() {
        let mut p = vt100::Parser::new(4, 20, SCROLLBACK_ROWS);
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        p.process(long.as_bytes());

        resize_parser(&mut p, 4, 40);

        let first = p.screen().contents_between(0, 0, 1, 0);
        assert_eq!(first.trim_end(), long, "变宽之后应该躺成完整的一行：{first:?}");
    }

    /// 真实形状：Claude Code 登录印的那条 OAuth URL。450 个字符，在宽屏上
    /// 折成两行，窗口一窄就少了十来个字符 —— 这是 2026-09-09 真踩到的那次。
    #[test]
    fn a_long_url_survives_the_window_getting_narrower() {
        let url: String = std::iter::repeat_n("abcdefghij", 45).collect();
        assert_eq!(url.len(), 450);
        let mut p = vt100::Parser::new(24, 200, SCROLLBACK_ROWS);
        p.process(url.as_bytes());

        resize_parser(&mut p, 24, 120);

        let seen: String = p.screen().contents().lines().collect();
        assert!(seen.contains(&url), "450 字符的 URL 被截断了：{} 字符", seen.len());
    }

    /// 重排是逐格重发的，颜色不能在这一下丢掉 —— 丢了的话学生看到的是
    /// 「改了一下窗口大小，整屏变成灰的」。
    #[test]
    fn colors_survive_the_reflow() {
        let mut p = vt100::Parser::new(4, 20, SCROLLBACK_ROWS);
        p.process(b"\x1b[31;1mred\x1b[m plain");

        resize_parser(&mut p, 4, 12);

        let c = p.screen().cell(0, 0).expect("第一个格子");
        assert_eq!(c.fgcolor(), vt100::Color::Idx(1), "红色没了");
        assert!(c.bold(), "粗体没了");
        let plain = p.screen().cell(0, 4).expect("第五个格子");
        assert_eq!(plain.fgcolor(), vt100::Color::Default, "属性没关回去");
    }

    /// 光标要落在它原来那个字符上，不是「重放完停在哪算哪」。折行的长行
    /// 变窄之后行数会变，只按行列硬搬就搬错了。
    #[test]
    fn the_cursor_lands_on_the_same_character_it_was_on() {
        let mut p = vt100::Parser::new(4, 20, SCROLLBACK_ROWS);
        p.process(b"abcdefghijklmnopqrstuvwxyz0123456789");
        assert_eq!(p.screen().cursor_position(), (1, 16), "36 个字符，20 列");

        resize_parser(&mut p, 4, 15);

        // 逻辑行内偏移还是 36：36 / 15 = 2 行，36 % 15 = 6 列
        assert_eq!(p.screen().cursor_position(), (2, 6));
    }

    /// 备用屏不重排：那边归 agent 自己重画，而且没有滚屏历史，重放只会把
    /// 它画的东西挪歪。**这是有意留下的边界**，不是漏掉的分支。
    #[test]
    fn the_alternate_screen_is_not_reflowed() {
        let mut p = vt100::Parser::new(4, 20, SCROLLBACK_ROWS);
        p.process(b"\x1b[?1049h");
        p.process(b"abcdefghijklmnopqrstuvwxyz0123456789");

        resize_parser(&mut p, 4, 15);

        let first = p.screen().contents_between(0, 0, 1, 0);
        assert_eq!(first.trim_end().len(), 15, "备用屏应该原样交给 set_size 去截");
    }

    /// 底下那一片空行不许被当成内容发出去 —— 照着发换行会把真正的内容
    /// 顶出屏幕，变成「改了下窗口，上面的东西全没了」。
    #[test]
    fn the_blank_rows_below_the_content_do_not_push_it_off_the_screen() {
        let mut p = vt100::Parser::new(10, 20, SCROLLBACK_ROWS);
        p.process(b"first line");

        resize_parser(&mut p, 10, 12);

        assert!(
            p.screen().contents().contains("first line"),
            "内容被顶走了：{:?}",
            p.screen().contents()
        );
        assert_eq!(p.screen().scrollback(), 0);
    }

    /// 用户翻在半空中的时候改尺寸，锚必须量当前这一屏——`contents_between`
    /// 读的是翻到哪儿算哪儿，不先归零就会照着几十行之前的内容算。
    #[test]
    fn a_scrolled_back_view_does_not_fool_the_anchor() {
        let mut p = filled(10, 20);
        p.process(b"\r\nline10\r\nline11");
        p.screen_mut().set_scrollback(5);

        resize_parser(&mut p, 8, 20);

        let seen = p.screen().contents();
        assert_eq!(p.screen().scrollback(), 0, "改完尺寸应该回到底部");
        assert!(seen.contains("line11"), "最后一行被吃掉了：\n{seen}");
    }

    #[test]
    fn captures_command_output() {
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &[crate::sys::testing::tool("echo"), "hello-dct".to_string()],
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&p, "hello-dct"));
    }

    #[test]
    fn writes_input_to_process() {
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &[crate::sys::testing::tool("cat")],
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        p.write(b"ping-dct\n").unwrap();
        assert!(wait_for(&p, "ping-dct"));
    }

    #[test]
    fn reports_death() {
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &[crate::sys::testing::tool("true")],
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && p.is_alive() {
            sleep(Duration::from_millis(50));
        }
        assert!(!p.is_alive());
    }

    /// SIGKILL 之后必须 `wait()` 一次把尸体收掉。守护进程一活就是好几天，
    /// 每强杀一个会话留一个僵尸的话，进程表会慢慢被填满，而用户看不到
    /// 任何症状——直到某天起不了新会话。
    #[test]
    fn kill_now_leaves_no_zombie() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = PtySession::spawn(
            &[crate::sys::testing::tool("cat")],
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        let pid = p.process_id().expect("刚起来的进程该有 pid");

        p.kill_now().unwrap();
        assert!(!p.is_alive(), "杀完就不该再报活着");

        // 收干净了的话，这个 pid 已经不在进程表里。Unix 上这是 `kill(pid, 0)`
        // 的存在性探测，而僵尸仍然算「存在」——所以这条真的能分辨出「杀了但
        // 没收尸」，那正是它要守的东西。
        let alive_in_table = crate::sys::proc::alive(pid);
        assert!(!alive_in_table, "{pid} 还留在进程表里，说明没 wait 收尸");
    }

    /// `dct kill` 曾经说了一句它没做到的话。
    ///
    /// 2026-09-05 真机实测：`dct kill 3` 打印 `Killed session 3`、`dct ps`
    /// 立刻变 `stopped`，而那个会话的 `claude.exe` 还在进程表里活着——因为
    /// Windows 上 spawn 的是 `cmd.exe /c ...\claude.CMD`，`TerminateProcess`
    /// 只打得到 `cmd.exe` 那一层。补法见 `sys::job`。
    ///
    /// **判据用文件长度，不用 pid**：夹具里的孙子进程是 MSYS 的 sh 起的，
    /// `$!` 给的是 MSYS 自己那套 pid，跟 `sys::proc::alive` 认的 Windows pid
    /// 不是一回事。杀完之后文件还在长，就是孙子还活着——这一条不依赖任何
    /// pid 翻译。
    ///
    /// 孙子进程写满 200 次自己就停（约 40 秒）。这条测试要是红了，说明整棵
    /// 树没杀干净，那时候正好不该再留一个永远循环的进程在机器上。
    ///
    /// Unix 不跑这一条：那边的保证来自 pty 的前台进程组，跟这里的 job
    /// object 是两套东西（见 `sys::job` 模块头）。
    #[test]
    #[cfg(windows)]
    fn kill_takes_the_whole_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        // 相对路径：pty 的 cwd 就是这个临时目录，省掉把 Windows 路径塞进
        // sh 脚本时的反斜杠转义。
        let mut p = PtySession::spawn(
            &crate::sys::testing::sh_c(
                "for i in $(seq 1 200); do echo x >> tick; sleep 0.2; done &                  echo READY; sleep 300",
            ),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&p, "READY"), "夹具没起来");

        let tick = dir.path().join("tick");
        let grew = {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut seen = 0;
            while Instant::now() < deadline {
                if let Ok(m) = std::fs::metadata(&tick) {
                    if m.len() > seen && seen > 0 {
                        break;
                    }
                    seen = m.len();
                }
                sleep(Duration::from_millis(100));
            }
            seen > 0
        };
        assert!(grew, "孙子进程根本没跑起来，这条测试就守不住任何东西");

        p.kill().unwrap();

        let after_kill = std::fs::metadata(&tick).map(|m| m.len()).unwrap_or(0);
        // 孙子每 200ms 写一次，等 1.5 秒足够看出它还在不在写。
        sleep(Duration::from_millis(1500));
        let later = std::fs::metadata(&tick).map(|m| m.len()).unwrap_or(0);

        assert_eq!(
            after_kill, later,
            "杀掉会话之后孙子进程还在写（{after_kill} → {later}），             整棵进程树没带走——这正是 `dct kill` 报「已杀」却留下 claude.exe 的那个洞"
        );
    }

    #[test]
    fn spawn_passes_env_to_the_child() {
        use std::collections::BTreeMap;
        let dir = tempfile::tempdir().unwrap();
        let mut env = BTreeMap::new();
        env.insert("DCT_TEST_MARKER".to_string(), "看得见我".to_string());

        let p = PtySession::spawn(
            &crate::sys::testing::sh_c("echo $DCT_TEST_MARKER; sleep 5"),
            &env,
            dir.path(),
            24,
            80,
        )
        .unwrap();

        assert!(
            wait_for(&p, "看得见我"),
            "profile 里的 env 必须传给子进程，否则换 base_url 的 agent 全起不来"
        );
    }

    /// `ps -o stat=` 是 Unix 的问法，Windows 上没有对应物（那边也没有
    /// 僵尸进程这个概念——句柄关掉进程就没了）。这条测试守的是 Unix 的
    /// 收尸路径，按平台跳过而不是改写。
    #[test]
    #[cfg(unix)]
    fn drop_reaps_child_process() {
        let dir = tempfile::tempdir().unwrap();
        let pid = {
            let p = PtySession::spawn(
                &[crate::sys::testing::tool("cat")],
                &Default::default(),
                dir.path(),
                24,
                80,
            )
            .unwrap();
            p.write(b"alive\n").unwrap();
            assert!(wait_for(&p, "alive"));
            p.process_id().expect("需要拿到子进程 pid")
        }; // 这里 drop

        // 给 Drop 一点时间完成回收
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            let stat = String::from_utf8_lossy(&out.stdout).trim().to_string();
            // 进程完全消失（ps 无输出）才算回收干净；Z 开头是僵尸
            if stat.is_empty() {
                break;
            }
            assert!(!stat.starts_with('Z'), "drop 之后子进程是僵尸: {stat}");
            assert!(
                Instant::now() < deadline,
                "drop 之后子进程没有被回收: {stat}"
            );
            sleep(Duration::from_millis(50));
        }
    }

    /// 造一个吐 N 行然后挂着不退的会话
    fn spawn_lines(dir: &Path, n: usize) -> PtySession {
        PtySession::spawn(
            &crate::sys::testing::sh_c(&format!(
                "i=1; while [ $i -le {n} ]; do echo line-$i; i=$((i+1)); done; sleep 30"
            )),
            &Default::default(),
            dir,
            24,
            80,
        )
        .unwrap()
    }

    /// 名单上的每一个都得真的被摘掉。脚本是从常量本身生成的——以后往
    /// 名单里加一个，这条测试自动跟着覆盖，不会出现「加了但没接上」。
    ///
    /// 进程级环境的注意事项同下面那条。
    #[test]
    fn a_new_agent_does_not_inherit_session_markers() {
        for k in INHERITED_SESSION_MARKERS {
            std::env::set_var(k, "leaked");
        }
        let refs: String = INHERITED_SESSION_MARKERS
            .iter()
            .map(|k| format!("${k}"))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c(&format!("echo \"markers=[{refs}]\"; sleep 5")),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(
            wait_for(&p, "markers=[]"),
            "会话标记必须在起 agent 之前全部摘掉，屏幕上是：{}",
            p.screen_text()
        );
    }

    /// agent 起来的时候手上不能还攥着 `NO_COLOR`：守护进程多半是从另一个
    /// agent 会话里被拉起来的，那边设了这个值，传下来就会让每个新会话的
    /// CLI 主动放弃上色。见 `INHERITED_DISPLAY_ASSUMPTIONS`。
    ///
    /// **这条测试改的是进程级的环境**（`env` 参数只能加不能减，摘除发生在
    /// 继承那一步，绕不过去）。并行跑的别的测试因此可能也看到 `NO_COLOR`，
    /// 没有一条测试会因为它变红——它只影响子进程上不上色，而其余夹具都是
    /// `sh` 脚本，本来就不上色。
    #[test]
    fn a_new_agent_does_not_inherit_no_color() {
        std::env::set_var("NO_COLOR", "1");
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c("echo \"no-color=[$NO_COLOR]\"; sleep 5"),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(
            wait_for(&p, "no-color=[]"),
            "NO_COLOR 必须在起 agent 之前被摘掉，屏幕上是：{}",
            p.screen_text()
        );
    }

    /// 反过来的另一半：profile 显式写回来的那一份必须赢。摘除在前、profile
    /// 在后，这个顺序就是「用户说了算」的全部实现。
    #[test]
    fn a_profile_can_put_no_color_back() {
        std::env::set_var("NO_COLOR", "1");
        let dir = tempfile::tempdir().unwrap();
        let mut env = std::collections::BTreeMap::new();
        env.insert("NO_COLOR".to_string(), "1".to_string());
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c("echo \"no-color=[$NO_COLOR]\"; sleep 5"),
            &env,
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(
            wait_for(&p, "no-color=[1]"),
            "profile 里写死的 NO_COLOR 该照旧生效，屏幕上是：{}",
            p.screen_text()
        );
    }

    #[test]
    fn keeps_history_that_scrolled_off_the_screen() {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_lines(dir.path(), 100);
        assert!(wait_for(&p, "line-100"));

        // 屏幕只有 24 行，line-1 早就滚出去了
        assert!(!p.screen_text().contains("line-1\n"));

        p.scroll_by(90);
        assert!(
            p.screen_text().contains("line-1\n"),
            "往上翻 90 行应该能看见最早那行"
        );
    }

    #[test]
    fn history_is_capped_at_the_configured_size() {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_lines(dir.path(), SCROLLBACK_ROWS + 500);
        assert!(wait_for(&p, &format!("line-{}", SCROLLBACK_ROWS + 500)));

        let st = p.scroll_state();
        assert_eq!(st.max, SCROLLBACK_ROWS, "上限就是上限，不能无限涨");
    }

    /// 用户往上翻着看的时候，判断忙闲要看的还是最底下那一屏（2027-01 实测：
    /// codex 正在输出，一往上翻看板就说它空闲）。
    #[test]
    fn the_live_screen_is_read_without_moving_the_view() {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_lines(dir.path(), 100);
        assert!(wait_for(&p, "line-100"));
        let at = p.scroll_by(40).offset;
        assert!(at > 0 && !p.screen_text().contains("line-100"));
        assert!(p.live_text().contains("line-100"));
        assert!(!p.last_line().is_empty() && p.live_text().contains(&p.last_line()));
        assert_eq!(p.scroll_state().offset, at, "看完要把用户的位置放回去");
    }

    #[test]
    fn scrolling_past_the_top_stops_at_the_top() {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_lines(dir.path(), 50);
        assert!(wait_for(&p, "line-50"));

        let st = p.scroll_by(i32::MAX);
        assert_eq!(st.offset, st.max, "翻到头就停在头，不能溢出");
    }

    #[test]
    fn scrolling_below_the_bottom_stops_at_the_bottom() {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_lines(dir.path(), 50);
        assert!(wait_for(&p, "line-50"));

        p.scroll_by(10);
        let st = p.scroll_by(-1000);
        assert_eq!(st.offset, 0, "往下翻过头就停在底部");
    }

    /// 回归测试：probe_max 会把偏移拨到顶当副作用，如果 scroll_by 先探测
    /// 上限再读“当前”偏移，读到的就永远是上限本身，而不是上一次滚动
    /// 停留的位置——每次增量滚动都会直接跳到最顶上。这里用一段远大于
    /// 步长的历史，确保两次小步滚动不会撞到顶（撞顶的话，错误实现和
    /// 正确实现会算出同一个答案，测不出问题）。
    #[test]
    fn scrolling_by_a_small_amount_twice_advances_instead_of_jumping_to_the_top() {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_lines(dir.path(), 200);
        assert!(wait_for(&p, "line-200"));

        let first = p.scroll_by(5);
        assert_eq!(first.offset, 5, "第一次滚 5 行应该刚好停在 5");

        let second = p.scroll_by(5);
        assert_eq!(second.offset, 10, "第二次滚 5 行应该接着往上，不是跳回顶");
    }

    /// 这条测的是 vt100 的行为，不是我们的代码——但整个「新输出时画面不动」
    /// 的设计都压在它上面（grid.rs:556-558）。它哪天变了，这里要第一个响。
    #[test]
    fn the_view_stays_put_when_new_output_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c(
                "i=1; while [ $i -le 60 ]; do echo line-$i; i=$((i+1)); done; \
                 sleep 1; echo MARKER-NEW; sleep 30",
            ),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&p, "line-60"));

        let before = p.scroll_by(30);
        assert!(wait_for_offset_to_grow(&p, before.offset));

        let after = p.scroll_state();
        assert!(
            after.offset > before.offset,
            "来了新行，偏移要跟着涨，画面才不动：{} -> {}",
            before.offset,
            after.offset
        );
    }

    fn wait_for_offset_to_grow(p: &PtySession, from: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if p.scroll_state().offset > from {
                return true;
            }
            sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn an_alternate_screen_app_has_no_history_to_scroll() {
        let dir = tempfile::tempdir().unwrap();
        // ESC[?1049h 进备用屏，然后吐一堆行
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c(
                "printf '\\033[?1049h'; i=1; while [ $i -le 60 ]; do echo alt-$i; \
                 i=$((i+1)); done; sleep 30",
            ),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&p, "alt-60"));

        let st = p.scroll_state();
        assert!(st.alt_screen, "应该认出它在备用屏上");
        assert_eq!(st.max, 0, "备用屏上没有历史，这跟真实终端一致");
    }

    /// 程序照 `TERM` 挑画屏指令：`TERM` 是 tmux / ghostty / kitty 那几种时，
    /// Antigravity（1.6.4 实拍）用 `CSI n \`` 跳到第几列、用 `CSI n b` 重复上一个
    /// 字。上游 vt100 两条都不认，整个画面就错位；补丁在 `vendor/vt100/src/perform.rs`。
    #[test]
    fn column_jumps_and_repeats_land_where_a_real_terminal_puts_them() {
        let shown = |bytes: &[u8]| {
            let mut p = vt100::Parser::new(4, 20, SCROLLBACK_ROWS);
            p.process(bytes);
            p.screen().contents()
        };
        // `\n` 不回行首，靠 HPA 跳回第 5 列。
        assert_eq!(shown(b"> terminal\n\x1b[5`light"), "> terminal\n    light");
        assert_eq!(shown(b"-\x1b[4b|"), "-----|");
        assert_eq!(shown("─\x1b[2b|".as_bytes()), "───|");
        assert_eq!(shown(b"a\x1b[2ab\x1b[1ec"), "a  b\n    c");
        assert_eq!(shown(b"\x1b[2;3fx"), "\n  x");
        // 前面什么都没有就没得重复；次数再大也不会卡住。
        assert_eq!(shown(b"\x1b[9bx"), "x");
        assert!(shown(b"z\x1b[65535b").ends_with('z'));
    }

    /// 滚动区从第一行开始时，滚出屏顶的行照样进历史——真实终端（xterm、
    /// iTerm2、Alacritty）都这么做，codex 的内联模式就靠这个把历史推到画面
    /// 上方。上游 vt100 在任何滚动区下都把这些行扔掉，dct 里于是翻不到 codex
    /// 的输出；`vendor/vt100` 的补丁改的就是这一条。Windows 上 ConPTY 本来就
    /// 把滚动区解释掉了，两个平台在这里给同一个答案。
    #[test]
    fn a_scroll_region_from_the_top_row_keeps_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c(
                "printf '\\033[1;20r'; i=1; while [ $i -le 60 ]; do echo rgn-$i; \
                 i=$((i+1)); done; sleep 30",
            ),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&p, "rgn-60"));
        assert!(
            p.scroll_state().max > 0,
            "滚动区从第一行开始，滚出去的行应该留在历史里"
        );
    }

    /// 滚动区不从第一行开始（顶上有一块固定的标题栏）时，滚走的行只是区域
    /// 内部的挪动，不是「滚出屏幕」——真实终端也不把它们放进历史。
    ///
    /// Unix 上我们读到的是原始字节流，DECSTBM 原样到达 vt100，于是没有历史。
    /// Windows 上中间隔着 ConPTY，有没有历史要看系统版本：老的 conhost 自己
    /// 解释掉滚动区、重新渲染成一行行普通输出，历史照常攒下来；新的（2026-12
    /// GitHub 的 windows-latest 上实测）则没有历史，跟 Unix 一样。两种都不是
    /// dct 的错，所以那边只验证「跑得完、读得到最后一行」。
    #[test]
    fn a_scroll_region_below_a_fixed_header_swallows_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c(
                "printf '\\033[3;20r'; i=1; while [ $i -le 60 ]; do echo rgn-$i; \
                 i=$((i+1)); done; sleep 30",
            ),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&p, "rgn-60"));
        #[cfg(unix)]
        assert_eq!(p.scroll_state().max, 0, "滚动区不在顶上，不该有历史");
    }

    #[test]
    fn a_plain_shell_does_not_own_the_scrolling() {
        let dir = tempfile::tempdir().unwrap();
        let p = spawn_lines(dir.path(), 10);
        assert!(wait_for(&p, "line-10"));
        assert!(
            !p.scroll_state().agent_owns,
            "没开鼠标上报的程序，滚轮归 dct"
        );
    }

    #[test]
    fn an_app_that_asks_for_the_mouse_owns_the_scrolling() {
        let dir = tempfile::tempdir().unwrap();
        // ESC[?1000h 开鼠标上报，跟 Claude Code 实测抓到的一样
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c("printf '\\033[?1000h'; echo mouse-on; sleep 30"),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&p, "mouse-on"));
        assert!(p.scroll_state().agent_owns);
    }

    use crate::proto::{MouseForward, MouseForwardKind};

    fn ev(kind: MouseForwardKind, col: u16, row: u16) -> MouseForward {
        MouseForward {
            col,
            row,
            kind,
            shift: false,
            alt: false,
            ctrl: false,
        }
    }

    #[test]
    fn sgr_encodes_a_wheel_scroll() {
        let out = encode_mouse(
            vt100::MouseProtocolMode::AnyMotion,
            vt100::MouseProtocolEncoding::Sgr,
            &ev(MouseForwardKind::WheelUp, 10, 20),
        )
        .unwrap();
        // 坐标是 1 起算的，所以 10,20 变成 11,21
        assert_eq!(out, b"\x1b[<64;11;21M".to_vec());
    }

    #[test]
    fn sgr_wheel_down_uses_a_different_button_code() {
        let out = encode_mouse(
            vt100::MouseProtocolMode::AnyMotion,
            vt100::MouseProtocolEncoding::Sgr,
            &ev(MouseForwardKind::WheelDown, 0, 0),
        )
        .unwrap();
        assert_eq!(out, b"\x1b[<65;1;1M".to_vec());
    }

    #[test]
    fn sgr_marks_release_with_a_lowercase_m() {
        let out = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Sgr,
            &ev(MouseForwardKind::Release(0), 4, 5),
        )
        .unwrap();
        assert_eq!(out, b"\x1b[<0;5;6m".to_vec());
    }

    #[test]
    fn modifiers_are_added_to_the_button_code() {
        let mut e = ev(MouseForwardKind::Press(0), 0, 0);
        e.shift = true;
        e.ctrl = true;
        let out = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Sgr,
            &e,
        )
        .unwrap();
        // 0 + 4(shift) + 16(ctrl) = 20
        assert_eq!(out, b"\x1b[<20;1;1M".to_vec());
    }

    #[test]
    fn default_encoding_uses_the_single_byte_form() {
        let out = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Default,
            &ev(MouseForwardKind::Press(0), 10, 20),
        )
        .unwrap();
        // 32+0, 32+11, 32+21
        assert_eq!(out, vec![0x1b, b'[', b'M', 32, 43, 53]);
    }

    #[test]
    fn default_encoding_refuses_coordinates_it_cannot_express() {
        // 单字节形式最多到 223；发一个截断的坐标会让 agent 以为你点在别处
        assert!(encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Default,
            &ev(MouseForwardKind::Press(0), 300, 5),
        )
        .is_none());
    }

    #[test]
    fn nothing_is_sent_when_the_agent_does_not_want_the_mouse() {
        assert!(encode_mouse(
            vt100::MouseProtocolMode::None,
            vt100::MouseProtocolEncoding::Sgr,
            &ev(MouseForwardKind::WheelUp, 1, 1),
        )
        .is_none());
    }

    /// X10（`?1000` 不带 release）只上报按下。发一个抬起事件过去，
    /// agent 会收到一个它没订阅的东西。
    #[test]
    fn x10_mode_drops_release_events() {
        assert!(encode_mouse(
            vt100::MouseProtocolMode::Press,
            vt100::MouseProtocolEncoding::Sgr,
            &ev(MouseForwardKind::Release(0), 1, 1),
        )
        .is_none());
    }

    /// legacy（非 SGR）协议里 release 用哨兵值 3，不是按钮号——单字节协议
    /// 没法告诉 agent 到底松开的是哪个按钮。重用按钮号会让 agent 把
    /// 「松开」读成「同一个按钮又按了一次」，拖拽/选区状态就会跟着错位。
    #[test]
    fn default_encoding_uses_the_release_sentinel_not_the_button_number() {
        let out = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Default,
            &ev(MouseForwardKind::Release(0), 0, 0),
        )
        .unwrap();
        // 32+3, 32+1, 32+1
        assert_eq!(out, vec![0x1b, b'[', b'M', 35, 33, 33]);
    }

    /// 同一个坐标上，按下和松开在 legacy 编码下必须是两个不同的字节串——
    /// 如果按钮号被直接照抄，这两个事件会长得一模一样，agent 完全无法
    /// 区分（这就是 CRITICAL 那个 bug 的可观测症状）。
    #[test]
    fn default_encoding_release_differs_from_a_press_at_the_same_spot() {
        let press = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Default,
            &ev(MouseForwardKind::Press(0), 0, 0),
        )
        .unwrap();
        let release = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Default,
            &ev(MouseForwardKind::Release(0), 0, 0),
        )
        .unwrap();
        assert_ne!(
            press, release,
            "agent 必须能分清「按下」和「松开」，否则选区/拖拽状态会错位"
        );
    }

    /// 单字节形式能表达的最大值是 223（编码字节 = 32+223 = 255，正好是
    /// u8 的上限）；wire 坐标 1 起算，所以内部 0 起算的列号最大能到 222。
    /// 这条和下面那条各自钉住边界的一侧，防止「> 255」被悄悄改成
    /// 「> 256」之类还能让旧测试蒙混过关的错误。
    #[test]
    fn default_encoding_accepts_the_largest_column_it_can_express() {
        let out = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Default,
            &ev(MouseForwardKind::Press(0), 222, 0),
        )
        .unwrap();
        // 32+0, 32+223, 32+1
        assert_eq!(out, vec![0x1b, b'[', b'M', 32, 255, 33]);
    }

    #[test]
    fn default_encoding_rejects_the_column_one_past_the_boundary() {
        assert!(encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Default,
            &ev(MouseForwardKind::Press(0), 223, 0),
        )
        .is_none());
    }

    /// `legacy_button` 是 Default 和 Utf8 共用的同一个变量，这里钉住
    /// release 哨兵没有在 Utf8 分支被漏掉（万一以后有人把两个分支的
    /// 按钮计算拆开重写）。
    #[test]
    fn utf8_encoding_also_uses_the_release_sentinel() {
        let out = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Utf8,
            &ev(MouseForwardKind::Release(0), 0, 0),
        )
        .unwrap();
        // 32+3, 32+1, 32+1，全部落在单字节 UTF-8 范围内
        assert_eq!(out, vec![0x1b, b'[', b'M', 35, 33, 33]);
    }

    /// ?1005 把 32+值 当 Unicode 码点编码成 UTF-8。一旦列号让这个码点
    /// 跨过 128（列号 >= 96 时，32 + 97 = 129），就必须变成两字节——
    /// 如果退化成 Default 那样的单字节形式，会吐出一个不合法的独立
    /// 字节，把 agent 之后的整段解析带崩。
    #[test]
    fn utf8_encoding_uses_multiple_bytes_once_the_column_passes_127() {
        let out = encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Utf8,
            &ev(MouseForwardKind::Press(0), 96, 0),
        )
        .unwrap();
        // 按钮=32(单字节)，列=32+97=129=U+0081(两字节 0xC2 0x81)，行=32+1=33(单字节)
        assert_eq!(out, vec![0x1b, b'[', b'M', 32, 0xC2, 0x81, 33]);
    }

    /// 两字节 UTF-8 能装下的最大码点是 0x7FF（2047），减掉固定加的 32，
    /// 单个值最大能到 2015；再大就要三字节，我们没实现也不该假装能编，
    /// 发不出去比编错更安全。
    #[test]
    fn utf8_encoding_refuses_coordinates_past_the_two_byte_ceiling() {
        assert!(encode_mouse(
            vt100::MouseProtocolMode::PressRelease,
            vt100::MouseProtocolEncoding::Utf8,
            &ev(MouseForwardKind::Press(0), 2016, 0),
        )
        .is_none());
    }

    /// vt100 0.16.2 的最小复现：宽字符、缩到比它窄、再写字 → panic。
    /// 先确认它真的会 panic（不然下面那个测试什么都没测到）；哪天升级的
    /// vt100 修好了，这条会红——那时把它和 `feed` 的兜底一起重新看一遍。
    fn poisoned_parser() -> vt100::Parser {
        let mut p = vt100::Parser::new(24, 80, SCROLLBACK_ROWS);
        p.process("文字".as_bytes());
        p.screen_mut().set_size(14, 3);
        p
    }

    #[test]
    fn vt100_still_panics_on_the_known_sequence() {
        let mut p = poisoned_parser();
        let r = std::panic::catch_unwind(AssertUnwindSafe(|| p.process(b"xy")));
        assert!(r.is_err(), "vt100 不再 panic 了：feed 的兜底可以重新评估");
    }

    /// 解析器 panic 之后：读线程不跟着死，换一个同尺寸的新解析器接着解析。
    #[test]
    fn feed_survives_a_parser_panic_and_keeps_parsing() {
        let parser = Mutex::new(poisoned_parser());
        feed(&parser, b"xy");
        feed(&parser, b"ok");
        let p = parser.lock().unwrap();
        assert_eq!(p.screen().size(), (14, 3), "新解析器沿用原来的尺寸");
        assert!(p.screen().contents().contains("ok"), "panic 之后的输出照样进画面");
    }

    /// 端到端：真 PTY、真读线程、走 dct 自己的 `resize`（先重排再改尺寸）。
    /// 这一串是对 `resize_parser` 做模糊测试找出来的最小复现：备用屏 + 宽字符
    /// + 缩窄 + `ECH`。以前读线程在这里死掉，之后的输出全都没人读。
    #[test]
    fn the_reader_keeps_reading_after_a_resize_that_breaks_vt100() {
        let dir = tempfile::tempdir().unwrap();
        let p = PtySession::spawn(
            &crate::sys::testing::sh_c(
                "printf '\\033[?1049h文字'; sleep 1; printf '\\033[3X'; sleep 1; printf 'ok'; sleep 30",
            ),
            &Default::default(),
            dir.path(),
            24,
            80,
        )
        .unwrap();
        assert!(wait_for(&p, "文字"));
        p.resize(26, 3).unwrap();
        assert!(wait_for(&p, "ok"), "读线程还在读：screen = {:?}", p.screen_text());
        assert!(p.is_alive());
    }

    /// 杀一个「退出时关终端要等输出排空、而没人读」的子进程，不能把调用方
    /// 永远卡在收尸上。2026-12-09 守护进程整个卡死就是这一下。
    #[test]
    #[cfg(unix)]
    fn reap_does_not_hang_on_a_child_whose_output_nobody_reads() {
        let pty = NativePtySystem::default()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new("sh");
        cmd.args(["-c", "head -c 1000000 /dev/zero; sleep 30"]);
        let mut child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        // 故意不读：让它把终端写满、卡在 write 上。
        sleep(Duration::from_millis(500));
        crate::sys::proc::hard_kill(child.process_id().unwrap());
        let started = Instant::now();
        reap(&mut *child, pty.master.as_raw_fd());
        assert!(
            started.elapsed() < REAP_WAIT + Duration::from_secs(1),
            "收尸超时了：{:?}",
            started.elapsed()
        );
        assert!(
            matches!(child.try_wait(), Ok(Some(_)) | Err(_)),
            "冲掉积压的输出之后它应该已经退完、被收走了"
        );
    }
}
