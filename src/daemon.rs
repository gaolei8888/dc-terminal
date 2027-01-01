use anyhow::Result;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::channel::telegram::Telegram;
use crate::channel::{ChannelError, Event};
use crate::profile::Profile;
use crate::profile::{all_profiles, command_exists, profiles_dir_for_socket, status_of};
use crate::projects::{store_path_for_socket, Store};
use crate::proto::{
    ErrorCode, InstallPrompt, LiveStagingProblem, LoginPrompt, PairStartedInfo, PairTick, PhoneState,
    PhoneStatus, ProfileEntry, Request, Response, SecretPrompt, WebInfo,
};
use crate::secrets::{secrets_path_for_socket, SecretStore, PHONE_OWNER_KEY, PHONE_TOKEN_KEY};
use crate::session::{recover, SessionManager};
use crate::verify::{send_probe, verify_with, VerifyOutcome};

/// 正在进行的配对，按 profile 名。**`device_code` 只活在这里。**
/// `Option` 里那个 `cancel` 标志是为了 `PairCancel` 能真的把线程停掉：
/// 停不掉的话，用户退出去了，后台还在替他领钥匙。
type PairTable = BTreeMap<String, PairSlot>;

// `started` 只被写入、不被这张表自己读回——真正要用它的是被
// `spawn_pair_poller` 直接 move 进后台线程闭包的那一份拷贝（出于同样
// 理由，它会在轮询线程结束后跟着线程一起消失）。留在 `PairSlot` 上是
// 因为这张表是配对状态唯一对外可查的地方：将来任何要在不碰后台线程的
// 前提下问「这条配对当初是哪个 device_code」的代码（诊断、网页）都该
// 来读这里，而不是各自再想办法把这份状态传一遍。
// `opt_in_llm` 不在此列——它是真的共享状态，`PairPoll` 写、后台线程读。
#[allow(dead_code)]
struct PairSlot {
    started: crate::pair::Started,
    tick: PairTick,
    /// 学生在配对屏上勾没勾「报错看不懂时让 AI 解释」，跟着这条配对一路
    /// 带到后台线程结束的那一刻——落盘（`pair_apply::apply`）发生在那时候，
    /// 界面早已经不在这条调用栈上了。
    ///
    /// **是 `Arc<AtomicBool>` 而不是 `bool`，因为这个值会变。** 学生是在
    /// `PairStart` 已经发出去之后才在屏幕上看见那行文案的（那一屏要等
    /// 网关先回一串码），他随后按 `l` 改主意时，唯一还在飞的请求是每
    /// 500ms 一次的 `PairPoll`——那条请求于是捎着当前值，落在这里，
    /// 后台线程在真正落盘的那一刻读它。共享一格而不是各存一份，是因为
    /// 「学生最后一次点头是什么」只能有一个答案。
    ///
    /// **只往一个方向变：true→false，一次配对之内不可逆。** 写它的
    /// `PairPoll` 分支用的是 `fetch_and` 而不是 `store`，理由写在那里：
    /// 界面和轮询线程两条时钟对不齐，而「学生当面拒绝了却因为抢输被当成
    /// 同意」是这个 bool 唯一不能出的错。
    opt_in_llm: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

/// 只有真正的守护进程（用默认 socket）才装说明卡。单元测试和集成测试把 socket 放进临时目录，
/// 它们绝不能去写用户真实的 `~/.claude` 等。
fn should_install_skill(socket: &Path, default: &Path) -> bool {
    socket == default
}

pub fn run(socket: &Path) -> Result<()> {
    let mgr = SessionManager::new();
    // 生死簿只在真正的守护进程里落盘。单元测试自己 `new()` 一个 manager，
    // 拿到的是不记账的那种——绝不能去写用户真实的 `~/.dct/sessions.log`。
    let journal_path = crate::proto::journal_path_for_socket(socket);
    mgr.journal.set_path(journal_path.clone());
    log_panics(journal_path);
    run_with_manager(socket, Arc::new(mgr))
}

/// 让每一次 panic 都在 sessions.log 里留一行，再交给原来的 hook。
///
/// 只在 `run()` 里装：测试走 `run_with_manager`，不能去写用户真实的日志。
/// 被 `catch_unwind` 接住的 panic 也会经过这里（hook 先于 unwind 执行）——
/// 这正是要的：被兜住了不等于不用查，见 `pty::feed`。
fn log_panics(journal_path: std::path::PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let journal = crate::journal::Journal::new();
        journal.set_path(journal_path.clone());
        let thread = std::thread::current();
        let at = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "?".into());
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("?");
        journal.panicked(thread.name().unwrap_or("unnamed"), &at, message);
        previous(info);
    }));
}

/// 供测试注入自定义 `SessionManager`（比如预先 `register_profile` 一个专供测试用的慢
/// profile），`run()` 只是用一个全新的 manager 调用它。
///
/// 这里不再包一层 `Mutex<SessionManager>`：`SessionManager` 自己已经是内部可变的
/// （见 `session.rs` 的注释），各方法自己负责该锁多细的粒度。如果外面再套一把大锁，
/// 就白做了那些细粒度设计——一个连接处理慢请求时又会把其它连接一起卡住。
pub fn run_with_manager(socket: &Path, mgr: Arc<SessionManager>) -> Result<()> {
    run_with_hooks(socket, mgr, DrainHooks::real())
}

/// 同 `run_with_manager`，平稳重启最后那一步（起 `__swap`、退出进程）可以
/// 换成假的——测试不能真的起小进程、更不能把测试进程退掉。
pub(crate) fn run_with_hooks(
    socket: &Path,
    mgr: Arc<SessionManager>,
    hooks: DrainHooks,
) -> Result<()> {
    // 建 socket、收紧权限、（Windows 上）留下 pid 文件，都在这一步里——
    // 「谁连得上谁就能以你的身份执行任意命令」，那道门的全部细节和它在
    // 两个平台上各能挡住什么，写在 `sys::ipc::bind_private`。
    //
    // 起不来的原因要落进 `daemon.log`：自动拉起的守护进程 stderr 是丢掉的
    // （`client::spawn_daemon`），不记下来用户就无从知道它为什么没起来。
    let listener = match crate::sys::ipc::bind_private(socket) {
        Ok(l) => l,
        Err(e) => {
            crate::client::append_daemon_log(socket, &format!("守护进程没能启动：{e}"));
            return Err(e.into());
        }
    };

    // 「怎么让 AI 玩三消」的说明卡：只在 Mac 上装（玩游戏要 dco，dco 只有 Mac 版），并且要等 socket
    // 绑成功以后——被另一个守护进程占着的时候，这个进程马上就退出，不该留下一个会写文件的线程。
    // 每 30 秒看一遍，是因为 agent 第一次运行才会建出自己的目录：用户装了 agent、开了会话，
    // 不用重启守护进程说明卡也会出现。
    #[cfg(target_os = "macos")]
    if should_install_skill(socket, crate::proto::socket_path().as_path()) {
        let _ = std::thread::Builder::new().name("game-skill".into()).spawn(|| loop {
            if let Some(home) = crate::sys::home() {
                let _ = crate::game::skill::install_all(&home);
            }
            std::thread::sleep(Duration::from_secs(30));
        });
    }

    // 给 dc-vault「规矩总表」页面写 `~/.dct/dco-rules.json`：起来先写一次，以后 dco 换版本就重写。
    // 在后台线程里跑（dco 没装、卡住、出错都不挡启动），也只在真正的守护进程里跑——
    // 测试的 socket 在临时目录，不该去问本机的 dco。不分平台：没装 dco 就什么都不做。
    if should_install_skill(socket, crate::proto::socket_path().as_path()) {
        crate::dco_rules::spawn_watcher(crate::dco_rules::path_for_socket(socket));
    }

    // 把 dct 自带的那份 Node 挂到**这个进程**的 PATH 上，第一件事就做。
    //
    // 必须是这里，不能是别处：仓库里已经定过「可用性判定放在守护进程里
    // 算，因为守护进程的 PATH 才是子进程真正会拿到的那个」（见
    // `profile.rs::command_exists`）。同一条路的另一半就是这一句——
    // 自带运行时里装的 agent，只有在守护进程自己看得见它的时候，才会
    // 既在菜单上显示成「可用」，又真的启动得起来。放在 `bind_private`
    // 之后是因为那一句才是「我确实是那个守护进程」的分界线。
    crate::runtime::activate(&crate::runtime::runtime_dir_for_socket(socket));
    // 位置也记给 SessionManager：启动时挂这一次**不够**。学生的机器上，
    // 这一刻可能连 git 都还没有——它是后来他在界面里选 agent 时才被
    // `dct install git` 装进这个目录的。建 agent 会话之前要再挂一遍，
    // 否则第一张快照会失败在「git 跑不起来」上。见 `reactivate_runtime`。
    mgr.set_runtime_dir(crate::runtime::runtime_dir_for_socket(socket));

    // 存放位置跟着 socket 走，测试把 socket 放临时目录就自动隔离，
    // 不会去动真实的 ~/.dct/projects.json / ~/.dct/secrets.toml / ~/.dct/profiles/。
    let store = Arc::new(Mutex::new(Store::load(&store_path_for_socket(socket))));
    let secrets = Arc::new(Mutex::new(SecretStore::load(&secrets_path_for_socket(
        socket,
    ))));
    let profiles_dir = profiles_dir_for_socket(socket);
    // `pair-models.toml` 锚在跟 `profiles_dir` 同一层的家目录下——见
    // `pair_apply.rs` 文件头和 `spawn_pair_poller` 上面 Ruling 1 那段：
    // `profiles_dir` 本身就是 `home/profiles`，往上退一层就是那个锚。
    if let Some(home) = profiles_dir.parent() {
        mgr.set_pair_models_home(home.to_path_buf());
    }

    // 上次守护进程还活着时留下的会话清单——**先读出来，再装路径**。
    // 装路径本身不写盘（`set_last_sessions_path` 只记一个 `PathBuf`），
    // 但装完之后紧接着的 `restore_last_sessions` 里每一次
    // `create_resuming` 都会触发一次 `persist_last_sessions`，把清单
    // 重写成「这一刻已经恢复出来的那几个」——顺序反过来的话，恢复的
    // 第一条会话建好的瞬间就把还没读到的其余条目冲掉。
    //
    // 路径跟 secrets/store 一样直接从 socket 推：这是一份可以随时重建
    // 的状态缓存，不是需要「只有真正的守护进程才落盘」那种审计意义上的
    // 生死簿（对比 `journal`，只有 `run()` 才给它装真实路径），装在
    // `run_with_manager` 里让直接调用它的测试也能验到恢复逻辑。
    let last_sessions_path = crate::last_sessions::last_sessions_path_for_socket(socket);
    let last_sessions_records = crate::last_sessions::load(&last_sessions_path);
    mgr.set_last_sessions_path(last_sessions_path);
    // 交接文件只在重启后头一回有用：30 天以前的删掉（取消掉的重启也会留几份）。
    prune_old_handoffs(
        &handoff_dir_for_socket(socket),
        HANDOFF_KEEP,
        std::time::SystemTime::now(),
    );
    // Ruling 3：这份状态槽是 `Request::PhoneStatus` 唯一的答案来源，也是
    // Task 5 的 bridge 线程要写的那个地方——两边共用同一把 `Mutex`，谁先谁后
    // 都不会看到半份数据。启动时只看密钥仓里有没有令牌：**不**在这里打一次
    // `getMe`（daemon 启动不该依赖网络才能起来，况且这条路径没法在单测里
    // 避开真实网络）。bot 用户名和是否已经配上人，都要等 bridge 真的跑起来
    // 之后才补全——这是 Task 5 的范围，这里先给一个诚实但不完整的初值。
    let phone = {
        let s = recover(secrets.lock());
        Arc::new(Mutex::new(initial_phone_status(&s)))
    };
    // 重启时密钥仓里已经有令牌：得立刻把 bridge 起起来，不然 `bot` 会一直
    // 停在 `None`——`ui/phone.rs::status_line` 那条「正在重新接上」的诚实
    // 文案只在这段窗口够短的前提下才站得住（Task 4 遗留发现，Task 5 来关）。
    // 没有令牌就什么都不做：`Bridge::new` 需要一个真的渠道，编不出一个。
    //
    // 这个槽是整个手机通道生命周期唯一的入口——重启、`PhoneSetToken`、
    // `PhoneUnpair`、`PhoneDisable` 全部通过它改变"当前是哪个 bridge 在跑"。
    // 任何时刻这里最多只有一个 `Some`，见 `bridge::replace`/`stop_current`
    // 的文档注释（C2/C3 的修复）。
    let bridge: Arc<Mutex<Option<crate::bridge::BridgeHandle>>> = Arc::new(Mutex::new(None));

    // Ruling 10：把 `tick()` 那头 unbounded 的 `mpsc::Sender<Event>` 接到
    // 这唯一常驻的消费者线程上——它读的是 `bridge` 这个槽，不是某一个具体
    // 的 `Bridge` 实例，换令牌/关掉都不会让它跟着重启或者留下第二条线程，
    // 见 `bridge::spawn_event_consumer` 的文档。`bridge` 此刻可能还是
    // `None`（没写过令牌）——没关系，消费者每次收到事件才现查槽里是谁。
    let (event_tx, event_rx) = std::sync::mpsc::channel::<Event>();
    // 局域网手机端那个 HTTP 服务。**默认不开**——它是这台机器上唯一一个
    // 对局域网敞口的东西，开不开是用户在设置页里的一次明确动作，
    // 不是装了 dct 就有的默认行为。
    let web: Arc<Mutex<Option<crate::web::Server>>> = Arc::new(Mutex::new(None));

    // 正在进行的配对，按 profile 名。跟 `secrets`/`phone` 一样是长活在
    // 这个进程里的共享状态，同样的理由：多个连接（桌面、后面 Task 6 的
    // 网页）都可能问起同一条正在跑的配对。
    let pairs: Arc<Mutex<PairTable>> = Arc::new(Mutex::new(BTreeMap::new()));

    // 直播状态槽，跟 `pairs`/`web` 一样长活在这个进程里、每条连接共享同一份。
    // `base`（学生链接的 origin）来自 `crate::live::relay_base()`——只看
    // `DCT_RELAY` 环境变量，**没有默认值**：没设就没有中转，`LiveStart`
    // 会被拒绝。见 `live.rs` 模块头「中转地址从哪来」。
    let live: Arc<crate::live::LiveState> =
        Arc::new(crate::live::LiveState::new(crate::live::relay_base()));

    // 留言和远程调用共用这一个收件口：远程调用经它走同一个 `handle`
    // （`Origin::Remote`），所以 `handle` 要的那些长活状态要先建好。
    let load = agent_sampler(profiles_dir.clone(), secrets.clone());
    // 先读一次垫着：否则重启后头一个来问的电脑什么都拿不到，会把这台当成
    // 版本旧。
    load.latest();
    let mesh_inbox: Arc<dyn crate::mesh::deliver::Inbox> = Arc::new(MeshInbox {
        local: crate::mesh::deliver::LocalInbox::new(mgr.clone()),
        mgr: mgr.clone(),
        store: store.clone(),
        secrets: secrets.clone(),
        profiles_dir: profiles_dir.clone(),
        phone: phone.clone(),
        bridge: bridge.clone(),
        event_tx: Mutex::new(event_tx.clone()),
        pairs: pairs.clone(),
        live: live.clone(),
        me: std::sync::OnceLock::new(),
        load,
    });
    // 多电脑：secrets 里有中转令牌才起。起在自己的线程上（`link::spawn`），
    // 续期也在那条线程上——**不在下面那个 200ms 的 tick 里做任何网络 IO**。
    // 放在一个槽里活到进程结束：守护进程开着的时候 `dct login`，要在这里
    // 把连接（重新）起起来，不能等下次重启。
    let mesh_ctl = Arc::new(MeshCtl {
        socket: socket.to_path_buf(),
        journal_path: mgr.journal.path(),
        inbox: Some(mesh_inbox.clone()),
        slot: Mutex::new(start_mesh(
            socket,
            &secrets,
            &profiles_dir,
            mgr.journal.path(),
            Some(mesh_inbox),
        )),
    });
    // 这台电脑在组里叫什么，开会话时要写进给 agent 的留言说明
    // （`session::peer_note`）。**必须在下面接回线程起来之前填好**：接回的
    // 会话也要带说明，晚一步的话平稳重启接回来的全都漏掉。所以多电脑那块
    // 挪到了接回前面——`start_mesh` 不打网络（连接在 `link::spawn` 的线程上
    // 慢慢连），挪上来不拖慢启动；接回本来就在后台，留言先到、会话还没回来
    // 的那一小段，挪之前也一样存在。之后每拍刷新一次，见下面投递线程。
    refresh_peer_note(&mesh_ctl, &mgr);
    if !last_sessions_records.is_empty() {
        // 记下来的会话编号先让出来：恢复期间用户新开的会话从更大的号开始，
        // 不抢马上要接回来的「3 号」。
        let max_id = last_sessions_records
            .iter()
            .filter_map(|r| r.id)
            .max()
            .unwrap_or(0);
        mgr.reserve_ids_up_to(max_id);
        mgr.set_restoring(true);
        let (all, _) = all_profiles(&profiles_dir);
        let (m, sec) = (mgr.clone(), secrets.clone());
        let lang = crate::drain::agent_lang(socket);
        // **在后台线程里接回，后台先开始应答。** 18 个会话、每个都要起进程
        // 再拍一张快照，大仓库里加起来能到几十秒；同步接回的话这段时间
        // 谁连上来都没人答，`dct restart` 和小进程会以为新后台没起来。
        // 接回期间界面照样能连、看板上的会话一个个出现；只有再一次重启
        // 会被挡回去（名册不全时落盘会丢会话，见 `DrainCtl::start`）。
        let spawned = std::thread::Builder::new()
            .name("restore".into())
            .spawn(move || {
                eprintln!("dct：正在接回上次的 {} 个会话……", last_sessions_records.len());
                let secret_of = |p: &str| recover(sec.lock()).get(p).map(str::to_string);
                let (skips, by_id, notes) =
                    restore_sessions_with(&last_sessions_records, &all, &secret_of, &m, lang);
                eprintln!("dct：会话接回完成。");
                // 真正被 TUI 拉起来的守护进程 stdio 全接到 `/dev/null`，上面几行
                // `eprintln!` 谁都看不见——记下来，交给 `Request::Profiles` 顶给
                // 界面，跟 `LlmUnavailable` 走的是同一条路。
                m.set_resume_skips(skips);
                // 「正在盯接回」的旗要在放下「正在接回」**之前**立起来：中间要是
                // 空一下，常驻会话的看守会趁这一下开出一个跟接回线程撞名的会话。
                // `watch_resumed_by_id` 不管怎么结束都会把它放下。
                m.set_resume_watching(true);
                m.set_restoring(false);
                // 按 id 接回的那些在后台盯一小会儿：接回失败（对话没了）的会马上
                // 退出，换一个新开的顶上，再补一句警告。**必须排在
                // `set_resume_skips` 之后**——那个是整份覆盖，后台补的警告要追加在
                // 它后面，不能被它冲掉。
                watch_resumed_by_id(m.clone(), all, by_id, RESUME_WATCH_WINDOW);
                // 「继续」/「先读交接」/存着的留言：等各自准备好再打。
                deliver_resume_notes(m.clone(), notes, RESUME_NOTE_TICK);
            });
        if let Err(e) = spawned {
            eprintln!("没能起接回会话的线程：{e}");
            mgr.set_restoring(false);
        }
    }

    // 出错解释要用的后端：进程一启动就 resolve 一次，不是每次会话失败才现查
    // ——`tick()` 绝不能在判失败的那一刻还去做「找后端」这种可能失败的活。
    // 抽成独立函数是为了能不起真实 socket/listener 就单测「没写 [llm] 就不该
    // 装后端」这条 Critical 修复本身，见下面 `install_llm_backend` 和它的测试。
    //
    // **必须排在 `start_phone_bridge` 之前**：`bridge::spawn` 起线程之前
    // 就把后端接好（同 writer/journal_path 那条「不留窗口」的道理），
    // 而 `start_phone_bridge` 读的是 `mgr.backend()`——先装后端再起 bridge，
    // 才不会让重启这条路径上的 `Bridge` 永远拿到一个「本该有、却还没来
    // 得及装」的 `None`。
    install_llm_backend(socket, &profiles_dir, &mgr);

    start_phone_bridge(&secrets, &phone, &bridge, &mgr, &|token| {
        Arc::new(Telegram::new(token)) as Arc<dyn crate::channel::Channel>
    });

    // **修复 1（最终整分支 review）。** 以前这里无条件调用
    // `mgr.set_event_sink`，`should_notify` 的第三道门（`has_channel`）
    // 因此永远判真——包括从没写过手机令牌的人。装上 sink 之后，
    // 每个会话的 Stopped/Failed/Vanished 转换都会截一次屏、包成
    // `Event` 送进这条队列，`spawn_event_consumer` 发现 `bridge` 槽是
    // `None` 才把它悄悄丢掉。这条路径从没让数据出过进程（不是泄露），
    // 但 `should_notify`/`event_tx` 两处文档注释说的「没配手机通知，
    // 试都不用试」因此是一句不成立的保证。
    //
    // 真正的修法是让这个 sink 只在功能确实被配置过时才装：启动时看
    // 密钥仓里有没有令牌——有，说明这次重启是在恢复一个已经开着的
    // 手机通知，`should_notify` 从进程一起来就该判真；没有，就跟
    // `initial_phone_status`/`start_phone_bridge` 一样，什么都不做。
    // `Request::PhoneSetToken` 成功时会重新调用一次 `set_event_sink`
    // 把它补上（用户从 `Off` 第一次填令牌走的正是这条路径），
    // `Request::PhoneDisable` 会调用 `clear_event_sink` 收回——两处
    // 都在 `handle()` 里，见那两个分支的注释。
    if recover(secrets.lock()).get(PHONE_TOKEN_KEY).is_some() {
        mgr.set_event_sink(event_tx.clone());
    }
    crate::bridge::spawn_event_consumer(event_rx, bridge.clone());

    // 看板点名叫醒：没有令牌就空转，`dct board login` 之后自己接上。
    crate::board::spawn(socket.to_path_buf(), mgr.clone(), secrets.clone());

    // 留言的投递线程：每秒看一眼排着队的留言，会话空下来就送一条。槽是空的
    // （还没登录）就什么都不做；登录之后槽里换上的那一份下一拍就接上。
    {
        let mc = mesh_ctl.clone();
        let note_mgr = mgr.clone();
        let news_bridge = bridge.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(crate::mesh::deliver::TICK);
            // 登录、退出、改名都在这一拍里跟上。
            refresh_peer_note(&mc, &note_mgr);
            if let Some((m, n)) = mc.running() {
                // 一拍里敲字 panic 了，这条线不能跟着死（`tick_catching`）。
                crate::mesh::deliver::tick_catching(&m);
                crate::mesh::task::auto::open_tick_catching(&m);
                crate::mesh::task::tick_catching(&m);
                let news = recover(m.lock()).task_news();
                if let Some(b) = recover(news_bridge.lock()).as_ref() {
                    news.iter().for_each(|t| b.say(t));
                }
                // 有人用邀请码进了组：新名单发给组里其余的电脑（`invite::flush_outbox`）。
                crate::mesh::invite::flush_outbox(&m, n.as_ref());
            }
        });
    }

    // 派活的收发：对方不在线、没回音的，隔一会儿再送。跟投递线程分开，慢的
    // 电脑不拖住往会话里敲字。
    {
        let mc = mesh_ctl.clone();
        std::thread::spawn(move || {
            let mut pace = crate::mesh::task::Pace::default();
            loop {
                std::thread::sleep(crate::mesh::task::SYNC_EVERY);
                if let Some((m, n)) = mc.running() {
                    crate::mesh::task::sync_catching(&m, n.as_ref(), &mut pace);
                }
            }
        });
    }

    // 派活：排队的再挑一遍，做着活的电脑问一声还在不在。又是一条线：问一圈
    // 关着的电脑能等二十几秒，不能耽误上面补送结果。
    {
        let mc = mesh_ctl.clone();
        std::thread::spawn(move || {
            let mut asked_at = 0;
            loop {
                std::thread::sleep(crate::mesh::task::SYNC_EVERY);
                if let Some((m, n)) = mc.running() {
                    crate::mesh::task::auto::place_tick_catching(&m, n.as_ref(), &mut asked_at);
                }
            }
        });
    }

    // 常驻会话（`[[keep]]`）。排在接回线程之后：`set_restoring(true)` 已经
    // 立起来了，看守第一轮就会等接回做完，不会跟它抢着开同一个会话。
    // 没写 `[[keep]]` 的人每 5 秒读一次配置文件，别的什么都不做。
    spawn_keep_watcher(
        socket,
        mgr.clone(),
        secrets.clone(),
        KeepClock::real(),
        Arc::new(AtomicBool::new(false)),
    );

    let tick_mgr = mgr.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(200));
        tick_mgr.tick();
    });

    // 推帧线程，整个守护进程生命周期只起一条：它自己每一轮去问「现在在播
    // 哪一场」，没播就什么也不做（见 `live::spawn_pusher` 的文档注释）。
    // 自己的线程——绝不能让这条线的网络 IO 混进上面那个 200ms 的 tick。
    crate::live::spawn_pusher(live.clone(), mgr.clone());

    // 平稳重启（`Request::Drain`）：同一时刻最多一场排空，所有连接共用。
    let drain = Arc::new(DrainCtl::new(socket, mgr.clone(), hooks));
    {
        let mc = mesh_ctl.clone();
        drain.set_held_source(Box::new(move || {
            mc.running()
                .map(|(m, _)| recover(m.lock()).held_texts())
                .unwrap_or_default()
        }));
    }

    // 各家额度。后台线程只在真正的守护进程里起：测试不该去读这台电脑上真实的
    // `~/.codex`，更不该拿假密钥去打真网站。
    let quota = Arc::new(crate::quota::watch::Center::new(
        socket.parent().unwrap_or(Path::new(".")),
        profiles_dir.clone(),
        secrets.clone(),
        Some(event_tx.clone()),
    ));
    if should_install_skill(socket, crate::proto::socket_path().as_path()) {
        quota.spawn();
    }

    for conn in listener.incoming() {
        let conn = conn?;
        let qt = quota.clone();
        let m = mgr.clone();
        let s = store.clone();
        let sec = secrets.clone();
        let pd = profiles_dir.clone();
        let ph = phone.clone();
        let br = bridge.clone();
        let et = event_tx.clone();
        let wb = web.clone();
        let pr = pairs.clone();
        let lv = live.clone();
        let mc = mesh_ctl.clone();
        let dr = drain.clone();
        std::thread::spawn(move || {
            if let Err(e) = serve(conn, m, s, sec, pd, ph, br, et, wb, pr, lv, mc, dr, qt) {
                eprintln!("连接处理失败: {e}");
            }
        });
    }
    Ok(())
}

/// 起脱离的 `dct __swap`。参数是 socket 和要起的那个 dct（`None` = 用旧后台
/// 自己的路径）。
pub(crate) type SwapFn = Box<dyn Fn(&Path, Option<&Path>) -> Result<()> + Send + Sync>;

/// 准备重启期间还没送进去的多电脑留言，按会话。最后一次落盘时记下来，
/// 重启后照常送（见 `RecordedSession::held_messages`）。
pub(crate) type HeldFn = Box<dyn Fn() -> std::collections::HashMap<u32, Vec<String>> + Send + Sync>;

/// 平稳重启最后那一步怎么做、租约多长。生产用 `DrainHooks::real()`，
/// 测试换成只记账的假货。
pub(crate) struct DrainHooks {
    /// 多久没收到 `DrainStatus { renew: true }` 就当 CLI 走了、取消排空。
    /// 在会话里敲的 `dct restart`（带着发起者）不看这一条，见 `drive`。
    pub lease: Duration,
    /// 排空线程多久看一次各会话。
    pub tick: Duration,
    /// 小进程起好之后，最多再等多久让 CLI 问到 `done: true` 再退出。
    pub linger: Duration,
    /// 起脱离的 `dct __swap`。
    pub swap: SwapFn,
    /// 退出进程。真的那个不返回。
    pub exit: Box<dyn Fn() + Send + Sync>,
}

/// 后台自己的路径。Linux 上二进制被就地换掉（先删再改名，`cargo install`
/// 和大多数安装器都这么做）之后，`/proc/self/exe` 读出来是
/// `…/dct (deleted)`——那个文件已经不在了，同一个路径上现在是新版本，正是
/// 要起的那个。
pub(crate) fn own_exe() -> Result<PathBuf> {
    Ok(strip_deleted(std::env::current_exe()?))
}

fn strip_deleted(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => PathBuf::from(s),
        None => p,
    }
}

impl DrainHooks {
    pub(crate) fn real() -> DrainHooks {
        DrainHooks {
            lease: Duration::from_secs(10),
            tick: Duration::from_millis(500),
            linger: Duration::from_secs(2),
            swap: Box::new(|socket: &Path, exe: Option<&Path>| {
                let exe = match exe {
                    Some(e) => e.to_path_buf(),
                    None => own_exe()?,
                };
                crate::client::spawn_swap(std::process::id(), socket, &exe)
            }),
            exit: Box::new(|| std::process::exit(0)),
        }
    }
}

/// 正在进行的那一场排空。
struct DrainRun {
    drain: crate::drain::Drain,
    /// 最后一次 `DrainStatus { renew: true }`（或者 `Drain` 本身）的时刻。
    last_poll: std::time::Instant,
    /// 已经进入落盘那一步：从这里开始取消不了，租约也不再管。
    finishing: bool,
    /// 已经落盘、小进程已起，马上退出。
    done: bool,
    /// 哪一场。线程靠它认出「我那一场已经被取消、又开了新的一场」。
    generation: u64,
    /// 敲 `dct restart` 的那个会话。有它就不看租约：agent 跑命令有时限，
    /// 时限一到 CLI 被掐掉，不能因此把重启也一起取消了。
    initiator: Option<u32>,
    /// 新后台用哪个 dct 起（CLI 带来的）。
    exe: Option<PathBuf>,
    /// 已经被请去写交接、或者被催过停下的会话。取消的时候要告诉它们
    /// 「不重启了，接着做」——不然它们会一直停在那儿等。
    told: Vec<u32>,
}

/// 平稳重启在后台这一侧的全部状态。见 `Request::Drain`。
pub(crate) struct DrainCtl {
    socket: PathBuf,
    mgr: Arc<SessionManager>,
    hooks: DrainHooks,
    run: Mutex<Option<DrainRun>>,
    generation: std::sync::atomic::AtomicU64,
    /// CLI 已经问到 `done: true` 了，可以退出。
    done_seen: AtomicBool,
    /// dct 打给 agent 的那几句话用哪种语言（`drain::agent_lang`）。
    lang: crate::i18n::Lang,
    /// 还没送进去的多电脑留言从哪儿拿。没装就是没有。
    held: Mutex<Option<HeldFn>>,
}

fn idle_progress() -> crate::drain::Progress {
    crate::drain::Progress {
        waiting: Vec::new(),
        remaining_s: 0,
        nudged: false,
    }
}

impl DrainCtl {
    pub(crate) fn new(socket: &Path, mgr: Arc<SessionManager>, hooks: DrainHooks) -> DrainCtl {
        DrainCtl {
            socket: socket.to_path_buf(),
            mgr,
            hooks,
            run: Mutex::new(None),
            generation: std::sync::atomic::AtomicU64::new(0),
            done_seen: AtomicBool::new(false),
            lang: crate::drain::agent_lang(socket),
            held: Mutex::new(None),
        }
    }

    /// 装上「还没送进去的留言从哪儿拿」。
    pub(crate) fn set_held_source(&self, f: HeldFn) {
        *recover(self.held.lock()) = Some(f);
    }

    fn progress_of(run: &DrainRun) -> Response {
        Response::DrainProgress {
            progress: run.drain.progress(std::time::Instant::now()),
            done: run.done,
            active: true,
        }
    }

    /// `Request::Drain`。已经在排空就只回进度。刚重启、还在接回会话的时候
    /// 不接：那时候名册还不全，落盘会把还没接回来的会话丢掉。
    fn start(
        self: &Arc<Self>,
        cfg: crate::drain::DrainConfig,
        initiator: Option<u32>,
        exe: Option<PathBuf>,
    ) -> Response {
        let mut slot = recover(self.run.lock());
        if let Some(run) = slot.as_ref() {
            return Self::progress_of(run);
        }
        if self.mgr.is_restoring() {
            return Response::Error(ErrorCode::StillRestoring);
        }
        let handoff_dir = handoff_dir_for_socket(&self.socket);
        if let Err(e) = std::fs::create_dir_all(&handoff_dir) {
            eprintln!("交接目录建不了（{}）：{e}", handoff_dir.display());
        }
        let members = self
            .mgr
            .list()
            .into_iter()
            .map(|s| crate::drain::Member {
                id: s.id,
                resumable: self.mgr.drain_resumable(s.id),
                is_agent: s.is_agent,
            })
            .collect();
        let now = std::time::Instant::now();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let run = DrainRun {
            drain: crate::drain::Drain::new(members, initiator, cfg, handoff_dir, now),
            last_poll: now,
            finishing: false,
            done: false,
            generation,
            initiator,
            exe,
            told: Vec::new(),
        };
        let resp = Self::progress_of(&run);
        *slot = Some(run);
        self.done_seen.store(false, Ordering::SeqCst);
        self.mgr.set_draining(true);
        drop(slot);
        let me = self.clone();
        std::thread::Builder::new()
            .name("drain".into())
            .spawn(move || me.drive(generation))
            .map(|_| resp)
            .unwrap_or_else(|e| {
                eprintln!("排空线程起不来：{e}");
                self.abandon(generation);
                Response::Error(ErrorCode::Internal(e.to_string()))
            })
    }

    /// `Request::DrainStatus`。
    fn status(&self, renew: bool) -> Response {
        let mut slot = recover(self.run.lock());
        match slot.as_mut() {
            None => Response::DrainProgress {
                progress: idle_progress(),
                done: false,
                active: false,
            },
            Some(run) => {
                if renew {
                    run.last_poll = std::time::Instant::now();
                }
                if run.done {
                    self.done_seen.store(true, Ordering::SeqCst);
                }
                Self::progress_of(run)
            }
        }
    }

    /// `Request::DrainCancel`。已经开始落盘就取消不了，回当前进度。
    fn cancel(&self) -> Response {
        let mut slot = recover(self.run.lock());
        if slot.as_ref().is_some_and(|run| run.finishing) {
            return Self::progress_of(slot.as_ref().expect("刚看过是 Some"));
        }
        let told = slot.take().map(|run| run.told).unwrap_or_default();
        self.mgr.set_draining(false);
        drop(slot);
        self.tell_called_off(&told);
        Response::DrainCancelled { told }
    }

    /// 撤掉第 `generation` 场（还是它的话），回到正常。
    fn abandon(&self, generation: u64) {
        let mut slot = recover(self.run.lock());
        if slot.as_ref().is_some_and(|r| r.generation == generation) {
            let told = slot.take().map(|run| run.told).unwrap_or_default();
            self.mgr.set_draining(false);
            drop(slot);
            self.tell_called_off(&told);
        }
    }

    /// 重启不做了：被请去写交接、被催过停下的会话，等它们准备好再告诉
    /// 一声「不重启了，接着做」。走重启后补投递的同一条路（等准备好、一次
    /// 一条、不重打）。
    fn tell_called_off(&self, told: &[u32]) {
        if told.is_empty() {
            return;
        }
        let dirs: std::collections::HashMap<u32, String> =
            self.mgr.list().into_iter().map(|s| (s.id, s.dir)).collect();
        let deadline = std::time::Instant::now() + crate::resume_notes::NOTE_WAIT;
        let notes = told
            .iter()
            .map(|&id| crate::resume_notes::Note {
                id,
                text: crate::drain::cancel_text(self.lang).to_string(),
                deadline,
                dir: dirs.get(&id).cloned().unwrap_or_default(),
                kind: crate::resume_notes::NoteKind::Cancel,
                needs_file: None,
            })
            .collect();
        deliver_resume_notes(self.mgr.clone(), notes, RESUME_NOTE_TICK);
    }

    /// 替第 `generation` 场往会话里打一句话。**拿着排空的锁打**：取消要么
    /// 发生在打之前（那就不打），要么发生在打完之后（那它已经记在 `told`
    /// 里，会被告知「不重启了」），不会有「已经取消了却还打进去一句」的缝。
    fn type_for_run(&self, generation: u64, id: u32, text: &str) {
        let mut slot = recover(self.run.lock());
        let Some(run) = slot.as_mut().filter(|r| r.generation == generation) else {
            return;
        };
        match crate::bridge::submit_once(&self.mgr, id, text) {
            crate::resume_notes::Sent::No => {
                eprintln!("往会话 {id} 打的话没打进去");
            }
            crate::resume_notes::Sent::Yes | crate::resume_notes::Sent::Partial => {
                if !run.told.contains(&id) {
                    run.told.push(id);
                }
            }
        }
    }

    /// 排空线程本体：每拍看一眼各会话，执行状态机给的动作。
    fn drive(&self, generation: u64) {
        loop {
            std::thread::sleep(self.hooks.tick);
            let states: std::collections::HashMap<u32, crate::session::SessionState> = self
                .mgr
                .list()
                .into_iter()
                .map(|s| (s.id, s.state))
                .collect();
            let now = std::time::Instant::now();
            let actions = {
                let mut slot = recover(self.run.lock());
                let Some(run) = slot.as_mut().filter(|r| r.generation == generation) else {
                    // 被取消了（或者已经换了一场），这条线程的事办完了。
                    return;
                };
                if run.initiator.is_none()
                    && now.saturating_duration_since(run.last_poll) > self.hooks.lease
                {
                    eprintln!("dct restart 那边不再问进度了，取消重启。");
                    drop(slot);
                    self.abandon(generation);
                    return;
                }
                let ready = |id: u32| self.mgr.ready_for_keys(id);
                let written = |p: &Path| p.is_file();
                let actions = run.drain.step(now, &states, &ready, &written);
                if actions
                    .iter()
                    .any(|a| matches!(a, crate::drain::Action::Finish { .. }))
                {
                    run.finishing = true;
                }
                actions
            };
            for a in actions {
                match a {
                    crate::drain::Action::AskHandoff { id, path } => {
                        let text = crate::drain::handoff_text_in(
                            &path,
                            self.lang,
                            self.mgr.continues_by_dir(id),
                        );
                        self.type_for_run(generation, id, &text);
                    }
                    crate::drain::Action::Nudge { id } => {
                        self.type_for_run(generation, id, crate::drain::nudge_text(self.lang));
                    }
                    crate::drain::Action::Finish {
                        interrupted,
                        handoffs,
                        initiator,
                    } => {
                        self.finish(generation, interrupted, handoffs, initiator);
                        return;
                    }
                }
            }
        }
    }

    /// 记状态、交给小进程、退出。小进程起不来就撤回排空、照常运行：
    /// 宁可不重启，也不能把所有会话杀了却起不来新的。
    fn finish(
        &self,
        generation: u64,
        interrupted: std::collections::HashSet<u32>,
        handoffs: std::collections::HashMap<u32, PathBuf>,
        initiator: Option<u32>,
    ) {
        // 留言是抄一份，不是取走：交接失败、照常运行下去的话，它们还在队列里
        // 照常送。落盘到退出之间这两秒新来的留言会丢——窗口很小，接受。
        let held = recover(self.held.lock())
            .as_ref()
            .map(|f| f())
            .unwrap_or_default();
        let marks = crate::session::RestartMarks {
            interrupted,
            handoffs,
            initiator,
            held,
        };
        self.mgr.persist_final_last_sessions(&marks);
        let exe = recover(self.run.lock())
            .as_ref()
            .and_then(|r| r.exe.clone());
        if let Err(e) = (self.hooks.swap)(&self.socket, exe.as_deref()) {
            eprintln!("平稳重启没交出去，照常运行：{e}");
            self.mgr.unfreeze_last_sessions();
            self.abandon(generation);
            return;
        }
        if let Some(run) = recover(self.run.lock()).as_mut() {
            run.done = true;
        }
        // 给 CLI 一点时间问到 `done: true`，它才知道该去等新后台了。
        let deadline = std::time::Instant::now() + self.hooks.linger;
        while !self.done_seen.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        // 走之前把会话一个个停掉，不靠退出时的挂断信号，见 `kill_all_now`。
        self.mgr.kill_all_now();
        (self.hooks.exit)();
    }
}

/// 交接文件放哪：socket 旁边的 `handoffs/`（真实环境里是 `~/.dct/handoffs`）。
fn handoff_dir_for_socket(socket: &Path) -> PathBuf {
    socket
        .parent()
        .map(|d| d.join("handoffs"))
        .unwrap_or_else(|| PathBuf::from("handoffs"))
}

/// 交接文件留多久：30 天。后台启动时把更老的删掉——它们只在重启后头一回
/// 有用，取消掉的重启也会留下几份。
const HANDOFF_KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

/// 删掉 `dir` 里改动时间早于 `now - keep` 的文件。目录不在、读不了都不算错。
fn prune_old_handoffs(dir: &Path, keep: Duration, now: std::time::SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let old = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > keep);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 守护进程里多电脑那一路还活着的东西。
pub(crate) struct MeshRuntime {
    pub mesh: Arc<Mutex<crate::mesh::Mesh>>,
    pub net: Arc<dyn crate::mesh::net::Net>,
    /// 连接线程和 `net` 共用的那一格令牌。再 `dct login` 一次就换这里。
    pub token: crate::link::Token,
    // 只为让连接线程活着；叫停在测试里用。
    #[allow(dead_code)]
    pub link: crate::link::LinkHandle,
}

type MeshParts = (
    Arc<Mutex<crate::mesh::Mesh>>,
    Arc<dyn crate::mesh::net::Net>,
);

/// 多电脑那个槽，以及（重新）起它要用到的东西。
pub(crate) struct MeshCtl {
    socket: PathBuf,
    journal_path: Option<PathBuf>,
    /// 留言送进会话用的那一头（`SessionManager`）。起 `Mesh` 时接上。
    inbox: Option<Arc<dyn crate::mesh::deliver::Inbox>>,
    slot: Mutex<Option<MeshRuntime>>,
}

impl MeshCtl {
    /// 槽里那一份的 `mesh` 和 `net`。拿到就放开槽锁——后面要打网络。
    fn running(&self) -> Option<MeshParts> {
        recover(self.slot.lock())
            .as_ref()
            .map(|rt| (rt.mesh.clone(), rt.net.clone()))
    }
}

/// 把「这台电脑在组里叫什么」和「说明用哪种语言」交给 `SessionManager`，
/// 开会话时写进给 agent 的留言说明（`session::peer_note`）。没登录（槽是空的）
/// 就是 `None`——那时 `dct send` 只会答「没登录」，说明一个字都不该给。
///
/// 名字在多电脑的锁里读、**放开锁之后**才交给会话那边：多电脑的代码会反过来
/// 调进会话（敲留言），拿着这把锁去碰会话就是两头互等。
fn refresh_peer_note(ctl: &MeshCtl, mgr: &SessionManager) {
    let name = ctl
        .running()
        .and_then(|(m, _)| recover(m.lock()).address_name());
    mgr.set_machine_name(name);
    mgr.set_agent_lang(crate::drain::agent_lang(&ctl.socket));
}

/// `Mesh*` 请求。只从本机 socket 上来（见 `Request::MeshStatus` 的文档）。
///
/// `transport` 是跟网关换令牌那一下：生产传 `login::http_transport`，测试
/// 传假的。
fn handle_mesh(
    req: Request,
    ctl: &MeshCtl,
    secrets: &Arc<Mutex<SecretStore>>,
    profiles_dir: &Path,
    transport: crate::mesh::login::Transport,
) -> Response {
    use crate::mesh::group;
    use crate::proto::MeshProblem;
    let view = |ctl: &MeshCtl| Response::Mesh(mesh_view(ctl));
    let r: Result<Response, MeshProblem> = match req {
        Request::MeshStatus => Ok(view(ctl)),
        Request::MeshLogin => mesh_login(ctl, secrets, profiles_dir, transport).map(|_| view(ctl)),
        // 还没登录就先登录（要已配对 DC 账号，同 `dct login`），再用码加入。
        Request::MeshJoin { code, name } => (match ctl.running() {
            Some(parts) => Ok(parts),
            None => mesh_login(ctl, secrets, profiles_dir, transport)
                .and_then(|_| ctl.running().ok_or(MeshProblem::NotLoggedIn)),
        })
        .and_then(|(m, n)| crate::mesh::invite::join(&m, n.as_ref(), &code, Some(&name)))
        .map(|_| view(ctl)),
        Request::MeshInvite => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, _)| recover(m.lock()).start_invite())
            .map(Response::MeshInvite),
        Request::MeshInviteCancel => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .map(|(m, _)| recover(m.lock()).cancel_invite())
            .map(|_| view(ctl)),
        Request::MeshRemove { name } => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, n)| group::remove(&m, n.as_ref(), &name))
            .map(|_| view(ctl)),
        Request::MeshRename { name, new_name } => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, n)| group::rename(&m, n.as_ref(), &name, &new_name))
            .map(|_| view(ctl)),
        Request::MeshPeers => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, n)| crate::mesh::deliver::peers(&m, n.as_ref()))
            .map(Response::MeshPeers),
        Request::MeshSend {
            to,
            text,
            from_session,
        } => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, n)| crate::mesh::deliver::send(&m, n.as_ref(), &to, &text, from_session))
            .map(Response::MeshSent),
        Request::TaskSend {
            to,
            text,
            timeout_s,
            from_session,
        } => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, n)| {
                crate::mesh::task::assign(&m, n.as_ref(), &to, &text, timeout_s, from_session)
            })
            .map(|(task, reach)| Response::TaskSent { task, reach }),
        Request::TaskNew {
            text,
            project,
            need,
            timeout_s,
            from_session,
        } => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, n)| {
                let n = n.as_ref();
                crate::mesh::task::auto::create(
                    &m, n, &text, &project, need, timeout_s, from_session,
                )
            })
            .map(|(task, reach)| Response::TaskSent { task, reach }),
        // 看板每两秒来问一次，没登录不是错。
        Request::TaskNews => Ok(Response::TaskNews(
            ctl.running().map_or_else(Vec::new, |(m, _)| recover(m.lock()).take_task_news()),
        )),
        Request::TaskList => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .map(|(m, _)| recover(m.lock()).task_list())
            .map(|(tasks, damaged)| Response::Tasks { tasks, damaged }),
        Request::TaskCancel { id, from_session } => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, _)| recover(m.lock()).task_cancel(&id, from_session))
            .map(Response::Task),
        Request::TaskDone {
            id,
            text,
            failed,
            from_session,
        } => ctl
            .running()
            .ok_or(MeshProblem::NotLoggedIn)
            .and_then(|(m, _)| recover(m.lock()).task_done(&id, &text, failed, from_session))
            .map(Response::Task),
        other => return Response::Error(ErrorCode::BadRequest(format!("{other:?}"))),
    };
    r.unwrap_or_else(|p| Response::Error(ErrorCode::Mesh(p)))
}

/// 现状。没登录（槽是空的）就只看磁盘：叫什么、有没有名单——**不生成钥匙**，
/// 问一句状态不该在磁盘上留下东西。
fn mesh_view(ctl: &MeshCtl) -> crate::proto::MeshView {
    if let Some((m, n)) = ctl.running() {
        return crate::mesh::group::view(&m, n.as_ref(), true);
    }
    let store =
        crate::mesh::store::Store::at(crate::mesh::store::dir_for_socket(&ctl.socket));
    crate::proto::MeshView {
        logged_in: false,
        name: store.name().unwrap_or_default(),
        endpoint: String::new(),
        in_group: matches!(store.roster(), Ok(Some(_))),
        members: Vec::new(),
        messages: Default::default(),
        invite: None,
        invite_note: None,
    }
}

/// `dct login`：拿 DC 账号的 `api_key` 换中转令牌、存下；连接已经在跑就
/// 换上新令牌，没在跑就起起来；还没有组就建一个只有自己的。
///
/// 打网关那一下**不攥着任何锁**（secrets 的锁在读 api_key 之后就放了）。
fn mesh_login(
    ctl: &MeshCtl,
    secrets: &Arc<Mutex<SecretStore>>,
    profiles_dir: &Path,
    transport: crate::mesh::login::Transport,
) -> Result<(), crate::proto::MeshProblem> {
    use crate::mesh::login::{self, DC_PROFILE, RELAY_TOKEN_EXP_KEY, RELAY_TOKEN_KEY};
    use crate::proto::MeshProblem;

    let api_key = recover(secrets.lock())
        .get(DC_PROFILE)
        .map(str::to_string)
        .ok_or(MeshProblem::NoDcAccount)?;
    let origin = pair_origin(profiles_dir, DC_PROFILE).ok_or(MeshProblem::NoDcAccount)?;
    let endpoint = match ctl.running() {
        Some((m, _)) => recover(m.lock()).endpoint().to_string(),
        None => {
            let store =
                crate::mesh::store::Store::at(crate::mesh::store::dir_for_socket(&ctl.socket));
            crate::mesh::Mesh::load(store)
                .map_err(|e| MeshProblem::LoginFailed(e.to_string()))?
                .endpoint()
                .to_string()
        }
    };
    let (token, exp) = login::fetch_token(&origin, &api_key, &endpoint, transport)
        .map_err(MeshProblem::LoginFailed)?;
    {
        let mut s = recover(secrets.lock());
        s.set(RELAY_TOKEN_KEY, &token)
            .and_then(|_| s.set(RELAY_TOKEN_EXP_KEY, &exp.to_string()))
            .map_err(|_| MeshProblem::NotSaved)?;
    }
    let mesh = {
        // `start_mesh` 在槽锁里调是安全的：
        // - 它**不打网络**：只读磁盘（钥匙、名单、config）、建一条线程；
        // - 它拿的锁只有两把，都不会反过来等这个槽：secrets 的锁（读一眼令牌
        //   就放，上面换令牌时已经放掉了；持有 secrets 锁的别处——续期闭包、
        //   密钥页——从不碰这个槽），和它自己刚新建的 `Mesh` 的锁（别人还拿
        //   不到）；
        // - `link::spawn` 起的线程不碰这个槽。
        // 攥着槽锁反倒是必须的：
        // 两个 `dct login` 同时走到这里，不锁的话会各起一条连接，其中一条
        // 永远没人叫停。
        let mut slot = recover(ctl.slot.lock());
        if let Some(rt) = slot.as_ref() {
            rt.token.set(token);
        } else {
            *slot = start_mesh(
                &ctl.socket,
                secrets,
                profiles_dir,
                ctl.journal_path.clone(),
                ctl.inbox.clone(),
            );
        }
        slot.as_ref()
            .map(|rt| rt.mesh.clone())
            .ok_or_else(|| MeshProblem::LoginFailed("多电脑的连接起不来".into()))?
    };
    recover(mesh.lock())
        .ensure_group()
        .map_err(|_| MeshProblem::NotSaved)?;
    Ok(())
}

/// secrets 里有中转令牌，就读出（第一次就生成）这台电脑的钥匙和名单，起一条
/// 连中转的线程。没有令牌就什么都不做——还没 `dct login` 过。
///
/// 中转地址来自 `config.toml` 的 `[mesh] relay`，默认 `mesh::DEFAULT_RELAY`。
/// 那个地址上线前连不上：`Link::run` 按退避一直重试，不报错、不刷屏。
fn start_mesh(
    socket: &Path,
    secrets: &Arc<Mutex<SecretStore>>,
    profiles_dir: &Path,
    journal_path: Option<PathBuf>,
    inbox: Option<Arc<dyn crate::mesh::deliver::Inbox>>,
) -> Option<MeshRuntime> {
    use crate::mesh::login::{self, Renewal, DC_PROFILE, RELAY_TOKEN_KEY};

    let token = recover(secrets.lock()).get(RELAY_TOKEN_KEY)?.to_string();

    let journal = Arc::new(crate::journal::Journal::new());
    if let Some(p) = journal_path {
        journal.set_path(p);
    }
    let store = crate::mesh::store::Store::at(crate::mesh::store::dir_for_socket(socket));
    let mesh = match crate::mesh::Mesh::load(store) {
        Ok(m) => {
            let m = m.with_journal(journal.clone());
            match inbox.clone() {
                Some(i) => m.with_inbox(i),
                None => m,
            }
        }
        Err(e) => {
            journal.mesh(&format!("not_started err={e}"));
            return None;
        }
    };
    let endpoint = mesh.endpoint().to_string();
    let Ok(endpoint_id) = dct_link::EndpointId::new(endpoint.clone()) else {
        // `endpoint_for` 算出来的恒合法；走到这里说明那边的格式变了。
        journal.mesh("not_started err=bad_endpoint");
        return None;
    };

    let relay = crate::config::Config::load(&crate::config::config_path_for_socket(socket))
        .mesh
        .relay();
    let cfg = crate::link::LinkConfig::new(relay, endpoint_id, token);

    let mesh = Arc::new(Mutex::new(mesh));
    let net: Arc<dyn crate::mesh::net::Net> = Arc::new(crate::mesh::net::LinkNet::new(cfg.clone()));
    // 远程调用的被操作一方：执行走同一个收件口，答复经这个 `net` 发。没有
    // 收件口（测试）就不接——不接就一律当开关关着。
    if let Some(i) = &inbox {
        crate::mesh::remote_host::attach(&mesh, i.clone(), net.clone());
    }

    let renew = {
        let secrets = secrets.clone();
        let token = cfg.token.clone();
        let origin = pair_origin(profiles_dir, DC_PROFILE);
        let journal = journal.clone();
        // 限速在 `Renewer` 里：成不成都至少隔十分钟，失败之后隔一小时。
        let renewer: Mutex<login::Renewer> = Mutex::new(login::Renewer::default());
        Arc::new(move || {
            let mut r = recover(renewer.lock());
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            match r.tick(
                std::time::Instant::now(),
                &secrets,
                &token,
                origin.as_deref(),
                &endpoint,
                now,
                &login::http_transport,
            ) {
                None | Some(Renewal::NotDue) => {}
                Some(Renewal::Renewed) => journal.mesh("relay_token_renewed"),
                // 记一条就接着用旧令牌：它可能还有将近一天。
                Some(Renewal::Failed(e)) => {
                    journal.mesh(&format!("relay_token_renewal_failed {e}"))
                }
            }
        }) as crate::link::BeforePoll
    };

    let token = cfg.token.clone();
    let link = crate::link::Link::with_handler(cfg, crate::mesh::route(mesh.clone(), None))
        .before_poll(renew);
    Some(MeshRuntime {
        mesh,
        net,
        token,
        link: crate::link::spawn(link),
    })
}

/// 守护进程刚起来（或者刚被 `run_with_manager` 构造出来）时，手机通知该
/// 处在哪个状态——只看密钥仓里有没有令牌，理由见调用点的注释。
fn initial_phone_status(secrets: &SecretStore) -> PhoneStatus {
    match secrets.get(PHONE_TOKEN_KEY) {
        Some(_) => PhoneStatus {
            state: PhoneState::WaitingForPairing,
            bot: None,
            owner: None,
        },
        None => PhoneStatus {
            state: PhoneState::Off,
            bot: None,
            owner: None,
        },
    }
}

/// 密钥仓里那份持久化的 owner 到底是什么状态——**三种情况必须分得清**，
/// 不能只有"有"和"没有"两种：
///
/// - `None`：从没配对过（或者是一次全新的令牌），**可以**打开配对。
/// - `Known`：配对完成过，值读得出来，直接拿去恢复，不重新打开配对。
/// - `Corrupt`：这个键**存在**，但读不出一个合法的 chat id（F3）。这
///   **不等于** `None`——`.and_then(...).ok()` 那种"解析失败就退化成
///   `None`"的写法会把它悄悄合并进"可以打开配对"，而"配对信息读不出来"
///   和"从没配过对"完全是两件事：前者曾经有一个真主人，只是这一条记录
///   坏了；把它当成后者处理，等于在 Ruling 9 明确禁止的地方又把门打开
///   给了任何人。正确的处理是拒绝启动配对，把这件事说给用户听。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupOwner {
    None,
    Known(i64),
    Corrupt,
}

/// 重启时该拿哪个 chat id 当 `Bridge` 的 `owner`——**必须**读密钥仓里
/// 持久化的那份，不能镶死成 `None`。镶死成 `None` 就是 C1：bot 用户名
/// 公开可搜，攻击者只要趁 dct 关着抢先发消息，重启后一旦 `owner` 又从
/// `None` 起步，`Bridge` 就会重新把"谁先发消息"当成配对的依据。
fn startup_bridge_owner(secrets: &SecretStore) -> StartupOwner {
    match secrets.get(PHONE_OWNER_KEY) {
        None => StartupOwner::None,
        Some(v) => match v.parse::<i64>() {
            Ok(id) => StartupOwner::Known(id),
            // F3：读不出来**绝不能**退化成 `None`——那等于把"这条记录坏了"
            // 当成"从没配过对"，重新把配对的门打开给第一个发消息的人。
            Err(_) => StartupOwner::Corrupt,
        },
    }
}

/// 配对完成那一刻，`Bridge` 要把 chat id 落盘用的回调。**跟令牌用同一个
/// 密钥仓、同一套原子写**——没有必要另起一份存储机制。落盘失败（比如
/// 磁盘满了）不往上抛：手机通知这条链路的原则跟 `journal.rs` 一样，
/// 记不下来是记账的事，不该连累到这条消息本身已经被正确处理这件事；
/// 唯一的代价是下次重启这段"重新打开配对"的窗口会意外地再出现一次，
/// 这一点在 stderr 留痕，方便事后查。
fn persist_owner_closure(secrets: Arc<Mutex<SecretStore>>) -> Box<dyn Fn(i64) + Send + Sync> {
    Box::new(move |chat_id: i64| {
        if let Err(e) = recover(secrets.lock()).set(PHONE_OWNER_KEY, &chat_id.to_string()) {
            eprintln!("手机配对的主人 id 落盘失败，重启后配对可能重新打开: {e}");
        }
    })
}

/// 守护进程启动时（或者被测试直接调用时）该不该起一个 bridge、起哪个。
/// **`make_channel` 是唯一的网络入口**，被抽成参数是因为这条路径以前完全
/// 没法在单测里验证"重启到底有没有认得持久化的 owner"——真实的
/// `Telegram::new` 会在后台线程里真的打一次网络。测试注入一个不碰网络、
/// 光靠自己的字段回答问题的假渠道，就能直接钉住 `owner` 参数传对了没有，
/// 不用管这次网络请求成不成功。
fn start_phone_bridge(
    secrets: &Arc<Mutex<SecretStore>>,
    phone: &Arc<Mutex<PhoneStatus>>,
    bridge: &Arc<Mutex<Option<crate::bridge::BridgeHandle>>>,
    mgr: &Arc<SessionManager>,
    make_channel: &dyn Fn(&str) -> Arc<dyn crate::channel::Channel>,
) {
    let (token, owner_state) = {
        let s = recover(secrets.lock());
        match s.get(PHONE_TOKEN_KEY) {
            Some(token) => (Some(token.to_string()), startup_bridge_owner(&s)),
            None => (None, StartupOwner::None),
        }
    };
    let Some(token) = token else {
        return;
    };

    // **F3 的修复。** 配对信息读不出来，不是"从没配过对"——绝不能当成
    // `None` 打开配对，那样任何人都能抢在真主人前面重新配对成功。老实
    // 拒绝起 bridge，把这件事说给用户听，让他知道该怎么办（重新粘贴一遍
    // 令牌：`Request::PhoneSetToken` 会清掉这条坏记录，见那边的注释）。
    let owner = match owner_state {
        StartupOwner::None => None,
        StartupOwner::Known(id) => Some(id),
        StartupOwner::Corrupt => {
            recover(phone.lock()).state =
                PhoneState::Broken("手机配对信息读不出来了，去设置页重新粘贴一遍令牌".to_string());
            return;
        }
    };

    let ch = make_channel(&token);
    crate::bridge::replace(
        bridge,
        ch,
        phone.clone(),
        owner,
        persist_owner_closure(secrets.clone()),
        // 敲字的能力和记账的文件——`Bridge` 起线程之前就该接好，不留
        // "轮询线程已经在跑、但还接不到 PTY"的窗口，见 `bridge::spawn`
        // 的文档注释。`mgr.clone()` 是 `Arc<SessionManager>`，它已经
        // `impl SessionWriter`（见 `bridge.rs`）。`mgr.journal.path()`
        // 跟会话生死用同一份文件——两本账本讲的是同一条时间线。
        Some(mgr.clone() as Arc<dyn crate::bridge::SessionWriter>),
        mgr.journal.path(),
        // 跟出错解释共用同一份后端（见 `SessionManager::backend`）——
        // `install_llm_backend` 必须已经跑过一次，调用方（`run_with_manager`）
        // 保证了这个顺序。`None`（没写 `[llm]`，或者写了但连不上）时
        // `Bridge` 里那两个功能安静下线，见 `bridge.rs::Bridge::backend`
        // 字段的文档。
        mgr.backend(),
    );
}

/// **`cfg.llm` 是 `None` 就什么都不做**：不 resolve、不装后端、也不打印
/// 任何一行——这是绝大多数用户的正常状态（没写过 `[llm]`），不是一种
/// 「本来该配却没配好」的错误。见 `config.rs` 头注释：出错解释会把一个
/// 失败会话屏幕上的原始内容送给模型，这必须是用户自己写下 `[llm]` 才
/// 触发的动作，不能因为「什么都没配」就替他打开、把他终端里的东西发
/// 给第三方。只有用户确实写了 `[llm]` 却指向一个连不上的后端时，才值得
/// 在 stderr 上留一行——那时候他大概率是想用这功能的，只是配错了。
/// 把上次守护进程还活着时记下的会话逐条接回来。**全程最佳努力**：一条
/// 记录目录没了、profile 被删了、或者建的时候本身就出错，只跳过那一条、
/// 留一句解释，绝不能因为一条坏记录就让其它本来接得回来的会话也一起
/// 泡汤。
///
/// 记着对话 id 的记录各接各的（`resume_id_args`），不参与分组；没 id 的
/// 旧记录里谁真的该带 `--continue`（谁不该）由 `last_sessions::continue_flags`
/// 这个纯函数决定——这里只管照着它的判定去调
/// `SessionManager::create_resuming`，不重新做一遍分组判断。
///
/// 返回值是**结构化的**跳过原因（`WarningCode`），不是拼好的句子——跟
/// `LlmUnavailable` 同一个理由：这份清单最终要经 `mgr.set_resume_skips`
/// 存起来、`Request::Profiles` 顶给界面（review 之后补上的路，
/// 见 `SessionManager::resume_skips` 的文档），界面按用户选的语言组句，
/// 守护进程自己不猜。**这不是它唯一的出口**：函数内部仍然直接
/// `eprintln!` 进度和跳过的原始信息（Chinese，纯诊断用，只有前台
/// `dct daemon` 或者截获 stderr 的测试看得见，跟 `install_llm_backend`
/// 那条注释是同一条限制），那条narration 不需要多语言、也不需要被测试
/// 断言内容，所以没有走返回值。
#[cfg(test)]
fn restore_last_sessions(
    records: &[crate::last_sessions::RecordedSession],
    all: &[Profile],
    secrets: &SecretStore,
    mgr: &SessionManager,
) -> Vec<crate::proto::WarningCode> {
    restore_sessions(records, all, secrets, mgr).0
}

/// 按对话 id 接回的会话，接回之后要在后台盯多久：这段时间里自己退出了
/// 就算「接回失败」（对话文件没了、agent 报错退出），换一个新开的顶上。
/// 再晚退出的不算——那是用户在接回来的对话里正常用着用着退出的。
const RESUME_WATCH_WINDOW: Duration = Duration::from_secs(20);

/// 一个按对话 id 接回、需要后台盯着的会话。
struct ResumedById {
    id: u32,
    record: crate::last_sessions::RecordedSession,
    secret: Option<String>,
}

/// 同 `restore_last_sessions`，另外交出按 id 接回的那些，给
/// [`watch_resumed_by_id`] 盯着。测试用：密钥直接从一份 `SecretStore` 里查，
/// 打给 agent 的话用中文。
#[cfg(test)]
fn restore_sessions(
    records: &[crate::last_sessions::RecordedSession],
    all: &[Profile],
    secrets: &SecretStore,
    mgr: &SessionManager,
) -> (
    Vec<crate::proto::WarningCode>,
    Vec<ResumedById>,
    Vec<crate::resume_notes::Note>,
) {
    restore_sessions_with(
        records,
        all,
        &|p| secrets.get(p).map(str::to_string),
        mgr,
        crate::i18n::Lang::Zh,
    )
}

/// 恢复的本体。`secret_of` 每条现查一次——恢复在后台线程里慢慢跑，不能
/// 一直攥着密钥仓的锁（界面要 `Profiles` 时也要那把锁）。
fn restore_sessions_with(
    records: &[crate::last_sessions::RecordedSession],
    all: &[Profile],
    secret_of: &dyn Fn(&str) -> Option<String>,
    mgr: &SessionManager,
    lang: crate::i18n::Lang,
) -> (
    Vec<crate::proto::WarningCode>,
    Vec<ResumedById>,
    Vec<crate::resume_notes::Note>,
) {
    use crate::proto::{SessionResumeSkipReason, WarningCode};

    let resume_flags = crate::last_sessions::continue_flags(records, all);
    let mut skips = Vec::new();
    let mut by_id = Vec::new();
    let mut notes = Vec::new();
    let total = records.len();

    // 没接回来的会话，替它存着的留言送不到了：每条都告诉用户一声。
    let held_dropped = |record: &crate::last_sessions::RecordedSession| {
        record
            .held_messages
            .iter()
            .map(|_| WarningCode::HeldMessageDropped {
                dir: record.dir.display().to_string(),
            })
            .collect::<Vec<_>>()
    };
    for (i, (record, &resume)) in records.iter().zip(resume_flags.iter()).enumerate() {
        // 一条会话的恢复可能要跑真正的子进程 spawn + 首次 git checkpoint
        // （agent profile 都要），仓库大的话这一步单独就要小半秒。这整段
        // 恢复是同步跑在守护进程真正开始接请求之前的（见调用点的注释），
        // 慢仓库、几个会话叠起来能拖出好几秒的静默——静默的等待在这个
        // 项目里是不被允许的（见 CLAUDE.md「一个不给下一步的等待就是没
        // 做完」那条同一精神：这里没有错误，但用户看到的现象是一样的，
        // 「怎么卡住了」）。只印到 stderr——只有前台 `dct daemon` 或者
        // 单测能看见，跟 `install_llm_backend` 那条注释是同一条限制：
        // 真正被 TUI 拉起来的那个守护进程，stdio 全被接到 `/dev/null`。
        eprintln!(
            "正在恢复第 {}/{total} 个会话：{}（{}）",
            i + 1,
            record.dir.display(),
            record.profile
        );
        if !record.dir.is_dir() {
            eprintln!(
                "跳过恢复：{} 这个目录已经不在了（profile：{}）",
                record.dir.display(),
                record.profile
            );
            skips.push(WarningCode::SessionResumeSkipped {
                dir: record.dir.display().to_string(),
                profile: record.profile.clone(),
                reason: SessionResumeSkipReason::DirGone,
            });
            skips.extend(held_dropped(record));
            continue;
        }
        if !all.iter().any(|p| p.name == record.profile) {
            eprintln!(
                "跳过恢复：{} 用的 {} 这个 agent 已经不在了",
                record.dir.display(),
                record.profile
            );
            skips.push(WarningCode::SessionResumeSkipped {
                dir: record.dir.display().to_string(),
                profile: record.profile.clone(),
                reason: SessionResumeSkipReason::ProfileGone,
            });
            skips.extend(held_dropped(record));
            continue;
        }

        let secret = secret_of(&record.profile);
        let tag = if record.tag.is_empty() {
            None
        } else {
            Some(record.tag.as_str())
        };
        let resumed = mgr.restore_tasked(
            &record.dir,
            &record.profile,
            secret.as_deref(),
            all,
            resume,
            tag,
            record.conversation_id.as_deref(),
            record.id,
            record.task.as_deref(),
        );
        if let Ok(id) = resumed {
            let resumed_by_id = crate::last_sessions::will_resume_by_id(record, all);
            let now = std::time::Instant::now();
            let dir = record.dir.display().to_string();
            if let Some(p) = crate::resume_notes::note_for(record, resumed_by_id, lang) {
                notes.push(crate::resume_notes::Note {
                    id,
                    text: p.text,
                    deadline: now + crate::resume_notes::NOTE_WAIT,
                    dir: dir.clone(),
                    kind: crate::resume_notes::NoteKind::Note,
                    needs_file: p.needs_file,
                });
            }
            // 带了 `--continue` 才算接回了点什么；profile 根本没有那个参数的不算。
            let continued = resume
                && all
                    .iter()
                    .any(|p| p.name == record.profile && !p.resume_args.is_empty());
            if crate::resume_notes::lost_without_handoff(record, resumed_by_id, continued) {
                skips.push(WarningCode::HandoffMissing { dir: dir.clone() });
            }
            // 准备重启期间替它存着的留言，排在「继续」后面，一条条照常送。
            for m in &record.held_messages {
                notes.push(crate::resume_notes::Note {
                    id,
                    text: m.clone(),
                    deadline: now + crate::resume_notes::MESSAGE_WAIT,
                    dir: dir.clone(),
                    kind: crate::resume_notes::NoteKind::Message,
                    needs_file: None,
                });
            }
            if resumed_by_id {
                by_id.push(ResumedById {
                    id,
                    record: record.clone(),
                    secret,
                });
            }
        }
        if let Err(e) = resumed {
            eprintln!(
                "跳过恢复：{}（{}）没能重新起来：{e}",
                record.dir.display(),
                record.profile
            );
            skips.push(WarningCode::SessionResumeSkipped {
                dir: record.dir.display().to_string(),
                profile: record.profile.clone(),
                reason: SessionResumeSkipReason::StartFailed,
            });
            skips.extend(held_dropped(record));
        }
    }

    (skips, by_id, notes)
}

/// 投递线程每隔多久看一次。
const RESUME_NOTE_TICK: Duration = Duration::from_millis(500);

/// 一句没送进去的话该给用户什么提示。「先读交接」没送进去、是因为交接
/// 文件到期限都没出现的，说的是「它没写成交接」，不是「它没准备好」。
fn dropped_warning(
    n: crate::resume_notes::Note,
    written: &dyn Fn(&Path) -> bool,
) -> crate::proto::WarningCode {
    use crate::proto::WarningCode;
    use crate::resume_notes::NoteKind;
    let dir = n.dir;
    match n.kind {
        NoteKind::Note if n.needs_file.as_deref().is_some_and(|p| !written(p)) => {
            WarningCode::HandoffMissing { dir }
        }
        NoteKind::Note => WarningCode::ResumeNoteDropped { dir },
        NoteKind::Cancel => WarningCode::CancelNoteDropped { dir },
        NoteKind::Message => WarningCode::HeldMessageDropped { dir },
    }
}

/// 在后台把重启后的话投递给各会话：等空闲再打（绕过「准备重启」的闸，
/// 此刻本来就不在排空），一次一条；等不到的变成一条界面警告。
/// 没东西要投递就不起线程。返回句柄只给测试 `join`。
fn deliver_resume_notes(
    mgr: Arc<SessionManager>,
    mut notes: Vec<crate::resume_notes::Note>,
    tick: Duration,
) -> Option<std::thread::JoinHandle<()>> {
    if notes.is_empty() {
        return None;
    }
    let spawned = std::thread::Builder::new()
        .name("resume-notes".into())
        .spawn(move || {
            while !notes.is_empty() {
                let states: std::collections::HashMap<u32, crate::session::SessionState> =
                    mgr.list().into_iter().map(|s| (s.id, s.state)).collect();
                let mut send =
                    |id: u32, text: &str| crate::bridge::submit_once(&mgr, id, text);
                let ready = |id: u32| mgr.ready_for_keys(id);
                let written = |p: &Path| p.is_file();
                let dropped = crate::resume_notes::step(
                    &mut notes,
                    std::time::Instant::now(),
                    &states,
                    &ready,
                    &written,
                    &mut send,
                );
                for n in dropped {
                    let w = dropped_warning(n, &written);
                    eprintln!("有一句话没送进去：{w:?}");
                    mgr.push_resume_skip(w);
                }
                if notes.is_empty() {
                    return;
                }
                std::thread::sleep(tick);
            }
        });
    match spawned {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("没能起重启后投递线程：{e}");
            None
        }
    }
}

/// 在后台盯着按 id 接回的会话，最多盯 `window` 这么久。哪个在这段时间里
/// **自己**退出了（被叫停的不算），就当接回失败：把那个死格子拿掉，在同一个
/// 目录、同一个 profile 下新开一个（新的对话 id、原来的名字），再经
/// `push_resume_skip` 告诉用户「没能接回原来的对话」。
///
/// 跑在单独的线程上，不挡守护进程开始接请求。没东西要盯就不起线程。
/// 返回线程句柄只是给测试 `join` 用。
fn watch_resumed_by_id(
    mgr: Arc<SessionManager>,
    all: Vec<Profile>,
    mut pending: Vec<ResumedById>,
    window: Duration,
) -> Option<std::thread::JoinHandle<()>> {
    use crate::proto::{EndedHow, SessionResumeSkipReason, WarningCode};
    use crate::session::Liveness;

    // 不管怎么结束（没东西可盯、盯完、线程起不来、panic）都放下「正在盯
    // 接回」的旗：放不下的话常驻会话的看守会一直停着手。
    struct Lower(Arc<SessionManager>);
    impl Drop for Lower {
        fn drop(&mut self) {
            self.0.set_resume_watching(false);
        }
    }
    let lower = Lower(mgr.clone());
    if pending.is_empty() {
        return None;
    }
    let spawned = std::thread::Builder::new()
        .name("resume-watch".into())
        .spawn(move || {
            let _lower = lower;
            let deadline = std::time::Instant::now() + window;
            loop {
                pending.retain(|w| match mgr.liveness(w.id) {
                    Liveness::Running => true,
                    // 被人停掉的（`stop`/`kill`）是用户的意思，不是接回失败：
                    // 不重开、不报警告。没听说过的（早被别处拿掉了）也没什么可盯。
                    Liveness::Ended(EndedHow::StoppedByUser | EndedHow::Killed)
                    | Liveness::Unknown => false,
                    // 自己退出了 = 接回失败。会话一停就从名册上抹掉，这里多半
                    // 是从最近结束的记录里认出来的；`discard` 对已经不在名册上
                    // 的会话什么都不做。
                    Liveness::Ended(EndedHow::ExitedOnItsOwn) => {
                        let r = &w.record;
                        eprintln!(
                            "{}（{}）没能接回原来的对话，重新开一个",
                            r.dir.display(),
                            r.profile
                        );
                        mgr.discard(w.id);
                        let tag = Some(r.tag.as_str()).filter(|t| !t.is_empty());
                        // 换一个新编号：重启后补投递的「继续」是按旧编号排的队，
                        // 新开的对话不该收到它（见 `resume_notes::step`）。
                        let reason = match mgr.restore_tasked(
                            &r.dir,
                            &r.profile,
                            w.secret.as_deref(),
                            &all,
                            false,
                            tag,
                            None,
                            None,
                            r.task.as_deref(),
                        ) {
                            Ok(_) => SessionResumeSkipReason::ConversationGone,
                            Err(e) => {
                                eprintln!("重新开也失败了：{e}");
                                SessionResumeSkipReason::StartFailed
                            }
                        };
                        mgr.push_resume_skip(WarningCode::SessionResumeSkipped {
                            dir: r.dir.display().to_string(),
                            profile: r.profile.clone(),
                            reason,
                        });
                        false
                    }
                });
                if pending.is_empty() || std::time::Instant::now() >= deadline {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    match spawned {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("没能起接回看守线程：{e}");
            None
        }
    }
}

/// 常驻会话（`[[keep]]`）的看守线程多久走一轮。改长之前先看
/// `keep::KeepWatch::step` 里那段「活了多久量到发现它没了的那一轮」。
const KEEP_TICK: Duration = Duration::from_secs(5);

/// 看守线程的钟：多久走一轮、「现在」是几点。生产用 `KeepClock::real()`；
/// 测试换一个每问一次就拨过一整轮的钟，不用真等 10 秒的退避。
pub(crate) struct KeepClock {
    tick: Duration,
    now: Box<dyn Fn() -> std::time::Instant + Send>,
}

impl KeepClock {
    fn real() -> KeepClock {
        KeepClock {
            tick: KEEP_TICK,
            now: Box::new(std::time::Instant::now),
        }
    }
}

/// `crate::keep::Roster` 落在真名册上的那一面。每轮新建一个：`profiles`
/// 是这一轮现读的全集，开会话要用它（磁盘上新建的 profile 才找得到）。
struct ManagerRoster<'a> {
    mgr: &'a SessionManager,
    secrets: &'a Mutex<SecretStore>,
    profiles: &'a [Profile],
}

/// 同一个目录的两种写法算一个：macOS 上 `/var/…` 和 `/private/var/…`、
/// 结尾带不带 `/`。规范化失败（目录没了）就按原样比。
fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

impl ManagerRoster<'_> {
    /// 名册上还活着的会话。已停止的不算：它马上就会被抹掉，算上它会让看守
    /// 以为常驻会话还在、不去重开。
    fn live(&self) -> impl Iterator<Item = crate::session::SessionInfo> {
        self.mgr
            .list()
            .into_iter()
            .filter(|s| s.state != crate::session::SessionState::Stopped)
    }

    fn is_its(s: &crate::session::SessionInfo, k: &crate::keep::Keep) -> bool {
        s.tag == k.name && s.profile == k.profile && same_dir(Path::new(&s.dir), &k.dir)
    }
}

impl crate::keep::Roster for ManagerRoster<'_> {
    fn paused(&self) -> bool {
        self.mgr.is_restoring() || self.mgr.is_draining() || self.mgr.is_resume_watching()
    }

    fn find(&self, k: &crate::keep::Keep) -> Option<u32> {
        self.live().find(|s| Self::is_its(s, k)).map(|s| s.id)
    }

    fn name_taken_elsewhere(&self, k: &crate::keep::Keep) -> bool {
        self.live().any(|s| s.tag == k.name && !Self::is_its(&s, k))
    }

    fn conversation_of(&self, id: u32) -> Option<String> {
        self.mgr.conversation_of(id)
    }

    fn open(
        &self,
        k: &crate::keep::Keep,
        conversation: Option<&str>,
        want_id: Option<u32>,
    ) -> Result<u32, String> {
        // 原来的编号上还躺着一个已停止、没来得及抹掉的格子：先拿掉，不然
        // `restore` 看见号被占了，会另发一个新号。号上是别的活会话就不动它。
        if let Some(id) = want_id {
            if self.mgr.list().iter().any(|s| {
                s.id == id && s.state == crate::session::SessionState::Stopped
            }) {
                self.mgr.discard(id);
            }
        }
        // 只为这一条短暂持锁，理由同接回线程的 `secret_of`。
        let secret = recover(self.secrets.lock())
            .get(&k.profile)
            .map(str::to_string);
        self.mgr
            .restore(
                &k.dir,
                &k.profile,
                secret.as_deref(),
                self.profiles,
                false,
                Some(&k.name),
                conversation,
                want_id,
            )
            .map_err(|e| {
                eprintln!("常驻会话「{}」没开起来：{e}", k.name);
                e.to_string()
            })
    }

    fn warn(&self, w: crate::proto::WarningCode) {
        // 同一个问题好了又坏，看守会再报一次；名单上已有就不再堆一句
        self.mgr.push_resume_skip_once(w);
    }
}

/// 看守的一轮：重读 `[[keep]]` 和 profile 全集，报新出现的配置警告，走一步。
/// `said` 是上一轮已经报过的那批配置警告。
#[allow(clippy::too_many_arguments)]
fn keep_round(
    watch: &mut crate::keep::KeepWatch,
    said: &mut Vec<crate::proto::WarningCode>,
    now: std::time::Instant,
    config: &Path,
    home: &Path,
    profiles_dir: &Path,
    mgr: &SessionManager,
    secrets: &Mutex<SecretStore>,
) {
    // 接回期间连配置警告也先不报：接回线程收尾时 `set_resume_skips` 整份
    // 覆盖，这时报的会被冲掉，而 `said` 记着「报过了」，就再也不报了。
    if mgr.is_restoring() || mgr.is_draining() {
        return;
    }
    let (keeps, warnings) = crate::keep::load(config, home);
    // 坏配置一直坏着，每 5 秒报一遍会把界面刷满：只报这一轮新出现的。
    // 修好之后它从 `said` 里掉出去，再写坏就再报。
    for w in &warnings {
        if !said.contains(w) {
            mgr.push_resume_skip_once(w.clone());
        }
    }
    *said = warnings;
    let (profiles, _) = all_profiles(profiles_dir);
    let roster = ManagerRoster {
        mgr,
        secrets,
        profiles: &profiles,
    };
    watch.step(now, &keeps, &profiles, &roster);
}

/// 起常驻会话的看守线程。每 `clock.tick` 走一轮 `keep_round`；一轮里 panic 了
/// 只记一句，下一轮照走——这条线死了，常驻会话就再也不会被重开。
/// `stop` 只给测试收线程用，生产里从不置位（线程不挡进程退出）。
pub(crate) fn spawn_keep_watcher(
    socket: &Path,
    mgr: Arc<SessionManager>,
    secrets: Arc<Mutex<SecretStore>>,
    clock: KeepClock,
    stop: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    let config = crate::config::config_path_for_socket(socket);
    let profiles_dir = profiles_dir_for_socket(socket);
    // `~` 是用户真正的家目录（`sys::home`，跟装说明卡、`dct` 其它地方一样），
    // 不是 socket 所在的 `~/.dct`。问不出家目录时退到 socket 往上两层：
    // 真正的守护进程 socket 就在 `~/.dct/daemon.sock`。
    let home = crate::sys::home()
        .or_else(|| socket.parent().and_then(Path::parent).map(Path::to_path_buf))
        .unwrap_or_default();
    let spawned = std::thread::Builder::new()
        .name("keep".into())
        .spawn(move || {
            let mut watch = crate::keep::KeepWatch::new();
            let mut said = Vec::new();
            while !stop.load(Ordering::SeqCst) {
                let now = (clock.now)();
                let round = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    keep_round(
                        &mut watch,
                        &mut said,
                        now,
                        &config,
                        &home,
                        &profiles_dir,
                        &mgr,
                        &secrets,
                    )
                }));
                if round.is_err() {
                    eprintln!("常驻会话看守这一轮出错了，下一轮再试");
                }
                std::thread::sleep(clock.tick);
            }
        });
    match spawned {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("没能起常驻会话看守线程：{e}");
            None
        }
    }
}

fn install_llm_backend(socket: &Path, profiles_dir: &Path, mgr: &SessionManager) {
    let Some(llm) =
        &crate::config::Config::load(&crate::config::config_path_for_socket(socket)).llm
    else {
        return;
    };
    let llm_secrets = SecretStore::load(&secrets_path_for_socket(socket));
    let (custom, _) = all_profiles(profiles_dir);
    let lookup = |n: &str| {
        custom
            .iter()
            .find(|p| p.name == n)
            .cloned()
            .or_else(|| Profile::builtin(n))
    };
    match crate::llm::resolve::resolve(llm, &lookup, &llm_secrets, &startup_oauth) {
        Ok(b) => {
            mgr.set_backend(Some(b));
            mgr.set_llm_problem(None);
        }
        Err(e) => {
            // stderr 这一行只有 `dct daemon` 前台跑的时候看得见：界面进程
            // 拉起守护进程时把 stderr 接到了 `/dev/null`（`spawn_daemon`——
            // 不然每一行都会糊在 TUI 上）。所以真正让用户看到的是记下来的
            // 这个码，`Request::Profiles` 会把它当成一条警告顶上去。
            eprintln!("dct: 出错解释开着，但连不上（{e:?}），会话照常跑");
            mgr.set_backend(None);
            mgr.set_llm_problem(Some(e));
        }
    }
}

/// 只有 claude/codex 有自己的 OAuth 关系，别的 provider 只能走用户自己填的
/// key（`resolve::resolve` 里 key 优先于 OAuth 那条顺序保证了这一点）。跟
/// `cli.rs::oauth_lookup` 是同一条规则，见那边的注释——**不要**把 kimi/glm/
/// deepseek/qwen-api 也映射到这两个查询上，那等于把用户的 Anthropic/OpenAI
/// 登录态发给几家跟它们毫无关系的第三方服务器。
///
/// 每份凭据都带着**出处**（`BorrowedFrom`）一起返回：按名字挑只是第一道关，
/// 名字是用户可以手写的，真正管用的是 `resolve::select_credential` 拿这个
/// 出处去比对目的地主机。
///
/// 单独写一份而不是复用 `cli.rs::oauth_lookup`：那边把两个查询做成了可注入
/// 的闭包参数，是为了单测能绕开真实 Keychain / `auth.json`；守护进程启动
/// 只跑一次真实查询，没有这个诉求，硬套那个签名反而要在这里现造两个闭包。
fn startup_oauth(name: &str) -> Option<crate::llm::creds::Borrowed> {
    use crate::llm::creds::{BorrowedFrom, Credential};
    match name {
        "claude" => crate::llm::creds::read_claude_oauth()
            .map(|t| (BorrowedFrom::ClaudeCli, Credential::Bearer(t))),
        "codex" => crate::llm::creds::read_codex_auth().map(|c| (BorrowedFrom::CodexCli, c)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn serve(
    stream: crate::sys::ipc::Stream,
    mgr: Arc<SessionManager>,
    store: Arc<Mutex<Store>>,
    secrets: Arc<Mutex<SecretStore>>,
    profiles_dir: PathBuf,
    phone: Arc<Mutex<PhoneStatus>>,
    bridge: Arc<Mutex<Option<crate::bridge::BridgeHandle>>>,
    event_tx: std::sync::mpsc::Sender<Event>,
    web: Arc<Mutex<Option<crate::web::Server>>>,
    pairs: Arc<Mutex<PairTable>>,
    live: Arc<crate::live::LiveState>,
    mesh: Arc<MeshCtl>,
    drain: Arc<DrainCtl>,
    quota: Arc<crate::quota::watch::Center>,
) -> Result<()> {
    let mut out = stream.try_clone()?;
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Request>(&line) {
            // 多电脑这几条只在这里答：从 HTTP 上来的请求走 `handle`，那边
            // 一律拒绝（出邀请码、加电脑，不能从局域网手机页上点）。
            Ok(
                req @ (Request::MeshStatus
                | Request::MeshLogin
                | Request::MeshJoin { .. }
                | Request::MeshInvite
                | Request::MeshInviteCancel
                | Request::MeshRemove { .. }
                | Request::MeshRename { .. }
                | Request::MeshPeers
                | Request::MeshSend { .. }
                | Request::TaskSend { .. }
                | Request::TaskNew { .. }
                | Request::TaskNews
                | Request::TaskList
                | Request::TaskCancel { .. }
                | Request::TaskDone { .. }),
            ) => handle_mesh(
                req,
                &mesh,
                &secrets,
                &profiles_dir,
                &crate::mesh::login::http_transport,
            ),
            // 平稳重启同样只从本机 socket 上来：局域网手机页不能让这台电脑重启。
            Ok(Request::Drain {
                wait_s,
                nudge_wait_s,
                initiator,
                now,
                exe,
            }) => drain.start(
                crate::drain::DrainConfig {
                    wait: Duration::from_secs(wait_s),
                    nudge_wait: Duration::from_secs(nudge_wait_s),
                    now,
                },
                initiator,
                exe.map(PathBuf::from),
            ),
            Ok(Request::DrainStatus { renew }) => drain.status(renew),
            Ok(Request::DrainCancel) => drain.cancel(),
            Ok(Request::Quota { lang }) => Response::Quota(quota.view(lang)),
            // 远程操作这两条要用到多电脑那一路（`MeshCtl`），也只从本机
            // socket 上来（`Origin::Local`）：局域网手机页不能替这台电脑开门，
            // 也不能借这台电脑去操作别的电脑。
            Ok(req @ (Request::RemoteCall { .. } | Request::RemoteControl { .. })) => {
                handle_remote(req, &mgr, &mesh)
            }
            // 本机 socket 这一路**带着** `web`：设置页要能开关那个监听口。
            // 从 HTTP 上来的请求走的是另一个调用点，那边传 `None`——手机
            // 自己开关不了它，也问不出那条带令牌的地址。
            Ok(req) => handle(
                req,
                &mgr,
                &store,
                &secrets,
                &profiles_dir,
                &phone,
                &bridge,
                &event_tx,
                Some(&web),
                &pairs,
                &live,
                Origin::Local,
            ),
            Err(e) => Response::Error(ErrorCode::BadRequest(e.to_string())),
        };
        writeln!(out, "{}", serde_json::to_string(&resp)?)?;
        out.flush()?;
    }
    Ok(())
}

/// 多电脑那一头的收件口：留言照旧交给 `LocalInbox`；远程调用先过授权表，
/// 再走跟本机 socket 同一个 `handle`（`Origin::Remote`）——另写一份分派等于
/// 养出第二套真相，远程看到的必须跟本机一致。
struct MeshInbox {
    local: crate::mesh::deliver::LocalInbox,
    mgr: Arc<SessionManager>,
    store: Arc<Mutex<Store>>,
    secrets: Arc<Mutex<SecretStore>>,
    profiles_dir: PathBuf,
    phone: Arc<Mutex<PhoneStatus>>,
    bridge: Arc<Mutex<Option<crate::bridge::BridgeHandle>>>,
    // `Inbox` 要 `Sync`；包一层锁，用的时候克隆一份出来。
    event_tx: Mutex<std::sync::mpsc::Sender<Event>>,
    pairs: Arc<Mutex<PairTable>>,
    live: Arc<crate::live::LiveState>,
    /// 这台电脑自己的 endpoint（授权表里不给自己发证），第一次用时从钥匙算。
    me: std::sync::OnceLock<String>,
    /// 负载和装好的 agent。两样都要起进程或遍历 PATH，而问它的人攥着 `Mesh`
    /// 锁，所以一起缓存、后台刷新。项目清单只是读内存，每次现取。
    load: AgentSampler,
}

/// 一次读齐：负载，和现在能开会话的 agent（各自登录了没有）。
#[derive(Debug, Clone, Default)]
struct Reading {
    machine: crate::sys::load::MachineLoad,
    agents: Vec<crate::mesh::task::choose::AgentOffer>,
}

type AgentSampler = crate::sys::load::Sampler<Reading>;

/// 问一个 agent 登录了没有，最多等多久。
const SIGNED_IN_TIMEOUT: Duration = Duration::from_secs(3);
/// 派活的探问等新读数最多等多久：读负载最慢 5 秒，查登录 3 秒，两样并排。
const FRESH_WAIT: Duration = Duration::from_secs(7);

fn agent_sampler(profiles_dir: PathBuf, secrets: Arc<Mutex<SecretStore>>) -> AgentSampler {
    crate::sys::load::Sampler::new(
        Arc::new(std::time::Instant::now),
        Arc::new(move || {
            let (all, _) = all_profiles(&profiles_dir);
            // 先把有没有密钥问完就放锁：下面要遍历 PATH。
            let keyed: std::collections::HashSet<String> = {
                let sec = recover(secrets.lock());
                all.iter()
                    .filter(|p| sec.get(&p.name).is_some())
                    .map(|p| p.name.clone())
                    .collect()
            };
            let agents = ready_agents(&all, &|n| keyed.contains(n), &command_exists);
            // 查登录要起进程：几个并排问，跟读负载也并排。
            std::thread::scope(|s| {
                let hs: Vec<_> = agents
                    .into_iter()
                    .map(|name| {
                        let p = all.iter().find(|p| p.name == name).cloned();
                        s.spawn(move || crate::mesh::task::choose::AgentOffer {
                            signed_in: p.and_then(|p| {
                                p.signed_in(&|c| {
                                    crate::sys::load::exit_ok(c, SIGNED_IN_TIMEOUT)
                                })
                            }),
                            name,
                        })
                    })
                    .collect();
                let machine = crate::sys::load::read_machine();
                let agents = hs.into_iter().filter_map(|h| h.join().ok()).collect();
                Reading { machine, agents }
            })
        }),
    )
}

/// 现在就能开会话的 agent 名。
fn ready_agents(
    all: &[crate::profile::Profile],
    has_secret: &dyn Fn(&str) -> bool,
    installed: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    all.iter()
        .filter(|p| p.is_agent && !p.backend_only)
        .filter(|p| {
            matches!(
                // 语言只影响「缺哪个依赖」里的显示名，这里不看。
                status_of(p, all, has_secret(&p.name), installed, crate::i18n::Lang::En),
                crate::profile::ProfileStatus::Ready
            )
        })
        .take(crate::mesh::deliver::MAX_LOAD_LIST)
        .map(|p| p.name.clone())
        .collect()
}

impl MeshInbox {
    /// 此刻的授权表和发件电脑的名字。**每次现读开关**：本机刚按了 `K`，
    /// 排在后面还没执行的调用也得被拒。读不出来一律当关。
    fn grants(&self, from: &str) -> (Vec<crate::mesh::remote::Grant>, String) {
        let Some(home) = self.mgr.dct_home() else {
            return (Vec::new(), from.to_string());
        };
        let st = crate::mesh::store::Store::at(home.join("mesh"));
        let Ok(Some(roster)) = st.roster() else {
            return (Vec::new(), from.to_string());
        };
        let name = roster
            .roster
            .member(from)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| from.to_string());
        let me = match self.me.get() {
            Some(me) => me.clone(),
            None => match st.load_or_create_keys(&crate::mesh::os_rand) {
                Ok(k) => self
                    .me
                    .get_or_init(|| dct_mesh::id::endpoint_for(&k.sign_pub()))
                    .clone(),
                Err(_) => return (Vec::new(), name),
            },
        };
        let grants = crate::mesh::remote::grants_for(st.remote_control(), &roster.roster, &me);
        (grants, name)
    }
}

impl MeshInbox {
    /// 叫这个名字的文件夹：最近的、钉住的项目，再加上现有会话的。不看磁盘。
    fn projects_named(&self, name: &str) -> Vec<PathBuf> {
        use crate::mesh::deliver::Inbox;
        let open = self.mgr.list().into_iter().map(|s| PathBuf::from(s.dir));
        let all = self.projects().into_iter().chain(open);
        all.filter(|d| {
            !name.is_empty() && crate::mesh::task::auto::project_of(&d.to_string_lossy()) == name
        })
        .collect()
    }
}

impl crate::mesh::deliver::Inbox for MeshInbox {
    fn sessions(&self) -> Vec<crate::session::SessionInfo> {
        self.local.sessions()
    }

    fn type_into(&self, id: u32, text: &str) -> Result<crate::mesh::deliver::Typed, String> {
        self.local.type_into(id, text)
    }

    fn tentacles(&self) -> Vec<String> {
        self.local.tentacles()
    }

    fn draining(&self) -> bool {
        self.local.draining()
    }

    fn load(&self) -> Option<crate::proto::PeerLoad> {
        let (r, age) = self.load.latest()?;
        Some(crate::proto::PeerLoad {
            machine: r.machine,
            age_s: Some(u32::try_from(age.as_secs()).unwrap_or(u32::MAX)),
            projects: self
                .projects()
                .iter()
                .take(crate::mesh::deliver::MAX_LOAD_LIST)
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            // 确定没登录的不算「现在就能开」。
            agents: r
                .agents
                .into_iter()
                .filter(|a| a.signed_in != Some(false))
                .map(|a| a.name)
                .collect(),
        })
    }

    fn offer(&self, project: &str) -> crate::mesh::task::choose::Offer {
        use crate::session::SessionState;
        let r = self.load.fresh(FRESH_WAIT).unwrap_or_default();
        let (all, _) = all_profiles(&self.profiles_dir);
        let dir = self.find_project(project);
        let sessions = self.mgr.list();
        crate::mesh::task::choose::Offer {
            os: std::env::consts::OS.to_string(),
            machine: r.machine,
            agents: r
                .agents
                .into_iter()
                // 看不出输入框什么时候出来的，话就不知道该何时送：不接活。
                .filter(|a| all.iter().any(|p| p.name == a.name && p.ready_pattern.is_some()))
                .collect(),
            last_agent: dir
                .as_deref()
                .and_then(|d| recover(self.store.lock()).own_profile_for(d)),
            has_project: dir.is_some(),
            project_busy: crate::mesh::task::auto::busy_in(&sessions, project),
            working: sessions.iter().filter(|s| s.state == SessionState::Working).count() as u32,
            restarting: self.draining() || self.settling(),
        }
    }

    fn knows_project(&self, name: &str) -> bool {
        !self.projects_named(name).is_empty()
    }

    fn find_project(&self, name: &str) -> Option<PathBuf> {
        self.projects_named(name).into_iter().find(|d| d.is_dir())
    }

    fn open_session(&self, dir: &Path, agent: &str, key: &str) -> Result<u32, String> {
        let (all, _) = all_profiles(&self.profiles_dir);
        if !all.iter().any(|p| p.name == agent && p.is_agent && p.ready_pattern.is_some()) {
            return Err(crate::i18n::msg::task_why(
                self.mgr.agent_lang(),
                &crate::mesh::task::choose::Why::NoAgent(agent.to_string()),
            ));
        }
        let secret = recover(self.secrets.lock()).get(agent).map(str::to_string);
        self.mgr
            .create_for_task(dir, agent, secret.as_deref(), &all, key)
            .map_err(|e| match e.downcast_ref::<crate::proto::CodedError>() {
                Some(c) => crate::i18n::msg::error(self.mgr.agent_lang(), &c.0),
                None => e.to_string(),
            })
    }

    fn task_sessions(&self) -> Vec<(u32, String)> {
        let all = self.mgr.list().into_iter();
        all.filter_map(|s| Some((s.id, self.mgr.task_of(s.id)?))).collect()
    }

    fn at_input(&self, id: u32) -> bool {
        self.mgr.at_input(id)
    }

    fn stop_session(&self, id: u32) {
        if let Err(e) = self.mgr.stop(id) {
            eprintln!("取消任务时停不掉 {id} 号会话：{e}");
        }
    }

    fn task_over(&self, id: u32) {
        self.mgr.task_over(id);
    }

    fn lang(&self) -> crate::i18n::Lang {
        self.mgr.agent_lang()
    }

    fn settling(&self) -> bool {
        self.local.settling()
    }

    fn remote_call(&self, from: &str, req: Request) -> Response {
        let (grants, name) = self.grants(from);
        if let Err(code) = crate::mesh::remote::allowed(&req, &grants, from, &self.projects()) {
            return Response::Error(code);
        }
        if let Request::TaskProbe { project } = &req {
            return Response::TaskOffer(self.offer(project));
        }
        let event_tx = recover(self.event_tx.lock()).clone();
        handle(
            req,
            &self.mgr,
            &self.store,
            &self.secrets,
            &self.profiles_dir,
            &self.phone,
            &self.bridge,
            &event_tx,
            // 远端电脑碰不到局域网手机页的开关（`web` 的语义见 `handle`）。
            None,
            &self.pairs,
            &self.live,
            Origin::Remote { from: name },
        )
    }

    fn projects(&self) -> Vec<PathBuf> {
        // 跟 `Request::Projects` 回的是同一份字符串：`allowed` 拿 `Create.dir`
        // 跟它逐个比。
        let st = recover(self.store.lock());
        st.list()
            .into_iter()
            .chain(st.pinned())
            .map(PathBuf::from)
            .collect()
    }
}

/// 一条请求从哪条路进 `handle`。
///
/// 跟 `web: Option<…>` 参数并存而没有并进来：并进来要动 `web.rs` 全部路由，
/// 留到以后。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// 本机 socket：桌面界面和命令行。
    Local,
    /// 局域网手机页。
    Http,
    /// 组里另一台电脑经中转发来的远程调用；`from` 是对方的电脑名。
    Remote { from: String },
}

/// `RemoteCall` / `RemoteControl`：只从本机 socket 上来（`serve` 分过来）。
///
/// `RemoteCall` 会打网络（最坏 `mesh::worst_case`，三次 ask），在这条连接
/// 自己的线程上等，**不攥 `MeshCtl` 的槽锁、也不攥 `Mesh` 锁**——几条看板连接
/// 同时调同一台电脑，各等各的。
fn handle_remote(req: Request, mgr: &SessionManager, mesh: &MeshCtl) -> Response {
    match req {
        Request::RemoteCall { peer, req } => match mesh.running() {
            Some((m, n)) => crate::mesh::call_remote(&m, n.as_ref(), &peer, *req),
            // 还没登录：没有中转，谁也够不着。
            None => Response::Error(ErrorCode::RemoteUnavailable { peer }),
        },
        Request::RemoteControl { set } => {
            let host = mesh
                .running()
                .and_then(|(m, _)| recover(m.lock()).remote_host());
            remote_control(mgr, set, host.as_deref())
                .unwrap_or_else(|e| Response::Error(to_code(e)))
        }
        other => Response::Error(ErrorCode::BadRequest(format!("{other:?}"))),
    }
}

/// 读 / 写远程操作开关。开关落在 mesh 目录（`remote_control.json`）。
/// `host` 是被操作的那一头（没登录、没接上就是 `None`）：在场名单从它拿，
/// 关开关时由它踢人。
fn remote_control(
    mgr: &SessionManager,
    set: Option<bool>,
    host: Option<&crate::mesh::remote_host::RemoteHost>,
) -> anyhow::Result<Response> {
    let home = mgr
        .dct_home()
        .ok_or_else(|| anyhow::anyhow!("dct 家目录未知，读不了远程操作开关"))?;
    let store = crate::mesh::store::Store::at(home.join("mesh"));
    if let Some(on) = set {
        // **先关开关、再踢人**：`kick_all` 只清已经排着的；开关还开着的那一
        // 小段里新到的调用会照样排进去、照样执行。先关上，新到的在收件那一步
        // 就被拒（`take_remote_call`），排着的再由 `kick_all` 拒掉，工作线程
        // 执行前也会现读开关（`MeshInbox::grants`）。
        store.set_remote_control(on)?;
        if !on {
            if let Some(h) = host {
                h.kick_all();
            }
        }
    }
    Ok(Response::RemoteControl {
        on: store.remote_control(),
        viewers: host
            .map(|h| h.viewers(std::time::Instant::now()))
            .unwrap_or_default(),
    })
}

#[allow(clippy::too_many_arguments)]
fn handle(
    req: Request,
    mgr: &Arc<SessionManager>,
    store: &Arc<Mutex<Store>>,
    secrets: &Arc<Mutex<SecretStore>>,
    profiles_dir: &Path,
    phone: &Arc<Mutex<PhoneStatus>>,
    bridge: &Arc<Mutex<Option<crate::bridge::BridgeHandle>>>,
    event_tx: &std::sync::mpsc::Sender<Event>,
    // 局域网手机端那个监听口。**`None` 表示「这条请求是从 HTTP 上来的」**，
    // 于是 `Web*` 三条一律拒绝。
    //
    // 用一个 `Option` 而不是在路由那边把这三条挡掉，是因为「谁能开关这个
    // 口子」是一条安全边界，而安全边界要长在**它保护的那个东西旁边**——
    // 挡在路由里的话，将来谁加一条新路由就可能顺手把它绕过去，而这里
    // 拿不到 `web` 是物理上做不到。
    web: Option<&Arc<Mutex<Option<crate::web::Server>>>>,
    pairs: &Arc<Mutex<PairTable>>,
    // 直播那个状态槽。跟 `phone` 一样是长活在这个进程里的共享状态：
    // 无论请求从桌面这条本机 socket 来还是从局域网手机端来，看到的都得是
    // 同一场直播（是不是允许后一条路控制开关，是下一个任务接配对身份时
    // 要定的边界，这里先跟 `phone` 一样两边都能看）。
    live: &Arc<crate::live::LiveState>,
    // 这条请求从哪来。**`Remote` 在函数第一步就按白名单过一遍**，不是路由
    // 层拦过就算数——这是第二道，第一道漏了（或者将来谁加了条新入口忘了
    // 拦）也到不了下面任何一支。
    origin: Origin,
) -> Response {
    if let Origin::Remote { .. } = &origin {
        if crate::mesh::remote::capability_of(&req).is_none() {
            return Response::Error(ErrorCode::RemoteForbidden);
        }
    }
    let r: anyhow::Result<Response> = match req {
        // 不碰任何状态，也不该失败：界面拿它判断「我该不该跟你说话」。
        Request::Hello => Ok(Response::Hello {
            protocol: crate::proto::PROTOCOL_VERSION,
        }),
        Request::Instance => Ok(Response::Instance {
            id: mgr.instance_id(),
        }),
        // 这两条要用到多电脑那一路，本机 socket 上来的在 `serve` 里就分走了
        // （`handle_remote`）；走到这里的是手机页（Http）或远端电脑（Remote，
        // 其实在上面白名单那一步就拒了）：
        // - `RemoteCall`：不许借这台电脑去操作第三台（A 转跳到 C）；
        // - `RemoteControl`：「允许我的其他电脑操作这台」的开关连读都不给——
        //   让别人替这台电脑开门，等于没有这道门。
        // - `Quota`：这一版只给本机看。
        // - `TaskProbe`：远端来的在 `MeshInbox::remote_call` 就答了，到这里的只有手机页。
        Request::RemoteCall { .. }
        | Request::RemoteControl { .. }
        | Request::Quota { .. }
        | Request::TaskProbe { .. } => Ok(Response::Error(ErrorCode::RemoteForbidden)),
        Request::List => Ok(Response::Sessions(mgr.list())),
        Request::Profiles { lang } => {
            let (all, mut warnings) = all_profiles(profiles_dir);
            let sec = recover(secrets.lock());
            if let Some(e) = sec.load_error() {
                // 密钥文件读不了要顶到界面上。静默的话用户会以为密钥丢了，
                // 而且这时候所有写入都被拒，他改什么都没反应。
                //
                // IMPORTANT 4（最终整分支 code review）：以前这里无条件拼一句
                // 「检查一下 {path}」——对权限错误说得通（去看看那个文件），
                // 但套在密钥文件损坏的情形上就是让用户去手改一个 README 明说
                // 不支持手改的文件。`load_error()` 现在返回的已经是一句自足、
                // 说清楚该干什么的中文（见 `SecretStore::load` 的注释），这里
                // 只负责把路径带上，不再叠加任何暗示"去编辑它"的措辞。
                warnings.insert(0, e.clone());
            }
            // 用户开了出错解释却接不上，这条原因只有这一条路能走到他眼前
            // （守护进程的 stderr 被丢弃了）。排在密钥/profile 那些警告后面：
            // 那几条是「你现在要用的东西坏了」，这条是「一个增强功能没生效」。
            if let Some(p) = mgr.llm_problem() {
                warnings.push(crate::proto::WarningCode::LlmUnavailable(p));
            }
            // 上次重启恢复会话时跳过的那几条——同样的道理：守护进程的
            // stderr 到不了用户眼前，这是唯一能让他知道「少了哪个、
            // 为什么」的路。排在最后：前面几条都是「你现在要用的东西
            // 坏了」，这条是「有一件过去的事没能完全成功」，优先级最低。
            warnings.extend(mgr.resume_skips());
            let entries = all
                .iter()
                .map(|p| {
                    // 只查一次，分别喂给 status_of（装没装排在密钥前面，见
                    // profile.rs 的注释）和 has_secret（密钥页要的是这个事实
                    // 本身，不能从 status 反推——见 ProfileEntry::has_secret
                    // 的注释）。两处用同一次查询结果，不会因为中间密钥文件
                    // 被并发改过而看到两个不一致的答案。
                    let has_secret = sec.get(&p.name).is_some();
                    let status = status_of(p, &all, has_secret, &command_exists, lang);
                    // **只在这个 profile 本来就能开工时才去问「登录了吗」。**
                    // 理由见 `needs_remote_login` 上那段。
                    let login = match &status {
                        crate::profile::ProfileStatus::Ready => {
                            crate::profile::needs_remote_login(p.login.as_ref(), crate::profile::has_local_browser()).map(|command| LoginPrompt { command })
                        }
                        _ => None,
                    };
                    ProfileEntry {
                        name: p.name.clone(),
                        label: p.display_label(lang),
                        note: p.display_note(lang),
                        status,
                        secret: p.secret.as_ref().map(|s| SecretPrompt {
                            hint: s.hint.get(lang).unwrap_or("").to_string(),
                            url: s.url.clone(),
                        }),
                        // 发给界面的是 `dct install <名字>`，不是 profile 里
                        // 那条 `npm i -g …`。界面会把这一行敲进一个 shell
                        // 会话，而一台只装了 dct 的电脑上没有 npm——原样发
                        // 过去，学生看到的第一句话就是「npm 不是内部或外部
                        // 命令」。`dct install` 那条路会先把运行时补上，
                        // 而且全程说人话（见 `cli::run_install`）。
                        //
                        // profile 里的 `[install].command` 仍然是唯一的事实
                        // 来源，只是由 `dct install` 去读它，不再由界面转发。
                        install: p.install.as_ref().map(|i| InstallPrompt {
                            command: vec!["dct".to_string(), "install".to_string(), p.name.clone()],
                            note: i.note.get(lang).unwrap_or("").to_string(),
                        }),
                        login,
                        has_secret,
                        backend_only: p.backend_only,
                        pairable: p.pairable,
                    }
                })
                .collect();
            // 裁菜单放在最后，**不能提前到 `all` 那一步**：上面的 `status_of`
            // 要拿全量清单去查「这条命令归谁」，先裁就查不着了（理由写在
            // `trim_menu` 上）。
            //
            // 每次开选择器都重读一遍配置文件：这是一个几百字节的文件，一次
            // 开选择器读一次的代价看不见；换来的是发机器的人改完配置，学生
            // 不用为了让它生效去重启守护进程——而「重启守护进程」对他意味着
            // 手上所有会话一起断。
            let menu = crate::config::Config::load(&crate::config::config_path_for_profiles_dir(
                profiles_dir,
            ))
            .menu;
            let entries = crate::profile::trim_menu(entries, &menu.agents);
            Ok(Response::Profiles { entries, warnings })
        }
        Request::Projects => {
            let st = recover(store.lock());
            Ok(Response::Projects {
                recent: st.list(),
                pinned: st.pinned(),
            })
        }
        Request::Create {
            dir,
            profile,
            remember,
        } => {
            let dir = PathBuf::from(dir);
            // 只借一眼这一个 profile 对应的密钥，锁拿完立刻放：`create()` 接下来要
            // 起 PTY 子进程，agent profile 还要跑一次 git checkpoint，这些都是慢
            // 操作（同样的原则见 session.rs::create 顶上的注释和它引用的
            // 「以下全是慢操作」那段）。锁如果跟着这段慢操作一起持有，Task 8 加的
            // SetSecret/DeleteSecret 就会被一个正在建的慢会话挡在门外——
            // 而这两个操作本身其实只需要极短时间。
            let secret = recover(secrets.lock()).get(&profile).map(str::to_string);
            // resolve_profile 要认得磁盘上的自定义 profile，不止内置那九个——
            // 否则「UI 上看着能用」和「create() 说没这个 profile」会对不上。
            let (all, _) = all_profiles(profiles_dir);
            let r = mgr
                .create(&dir, &profile, secret.as_deref(), &all)
                .map(|id| Response::Created { id });
            // 只有建成功了才记账。建失败的目录进了「最近项目」，
            // 下次还会被选中、还会失败。这把 store 锁跟上面的 secrets 锁完全无关，
            // 特意没有嵌套在一起拿，理由同上：不能让一把锁的持有时间绑架另一把。
            if r.is_ok() {
                let mut st = recover(store.lock());
                st.touch(&dir);
                // remember=false 是「帮你装 CLI」那条路径：它开的 shell 会话
                // 不是用户选的 agent，记了下次按 n 会掉进命令行。
                if remember {
                    st.set_last_profile_for(std::path::Path::new(&dir), &profile);
                }
            }
            r
        }
        Request::Input { id, text } => mgr.send_input(id, &text).map(|_| Response::Ok),
        // 自动来源（语音）：排空期间会被 `bridge::submit` 拒绝。
        Request::Submit { id, text } => {
            crate::bridge::submit(mgr, id, &text).map(|_| Response::Ok)
        }
        // 键名 → 字节的翻译在这儿做，不在网页里也不在中转里：那张表只有
        // 一份（`ui::key_to_input`），而这是唯一同时够得着它和会话的地方。
        Request::Key { id, name } => match crate::web::keys::bytes_for(&name) {
            Some(text) => mgr.send_input(id, &text).map(|_| Response::Ok),
            None => Ok(Response::Error(ErrorCode::BadRequest(format!(
                "不认识的键名：{name}"
            )))),
        },
        Request::Screen { id } => mgr.screen(id).map(|snap| Response::Screen {
            lines: snap.lines,
            cursor: snap.cursor,
            cursor_hidden: snap.cursor_hidden,
            state: snap.state,
            scroll: snap.scroll,
        }),
        Request::Screens { ids } => Ok(Response::Screens {
            screens: mgr.screens(&ids),
        }),
        Request::Resize { id, rows, cols } => mgr.resize(id, rows, cols).map(|_| Response::Ok),
        Request::Scroll { id, by } => mgr.scroll(id, by).map(Response::Scrolled),
        Request::Mouse { id, event } => mgr.forward_mouse(id, event).map(|_| Response::Ok),
        Request::Stop { id } => mgr.stop(id).map(|_| Response::Ok),
        Request::Kill { id } => mgr.kill(id).map(|_| Response::Ok),
        Request::Prune => Ok(Response::Pruned(mgr.prune())),
        Request::Undo { id } => mgr.undo(id).map(|_| Response::Ok),
        Request::Diff { id } => mgr.diff(id).map(Response::Diff),
        Request::SetSecret { profile, value } => recover(secrets.lock())
            .set(&profile, &value)
            .map(|_| Response::Ok),
        Request::DeleteSecret { profile } => recover(secrets.lock())
            .remove(&profile)
            .map(|_| Response::Ok),
        Request::LastProfile { dir } => Ok(Response::LastProfile(
            recover(store.lock()).last_profile_for(std::path::Path::new(&dir)),
        )),
        Request::PinProject { dir } => {
            recover(store.lock()).pin(std::path::Path::new(&dir));
            Ok(Response::Ok)
        }
        Request::UnpinProject { dir } => {
            recover(store.lock()).unpin(std::path::Path::new(&dir));
            Ok(Response::Ok)
        }
        // 永远不失败：没有解释（没配后端、还没算完、算失败了）跟「问不到」
        // 是同一件事，界面不用区分，统一显示今天就有的那句失败提示。
        Request::Explanation { id } => Ok(Response::Explanation(mgr.explanation(id))),
        Request::VerifySecret { profile, value } => {
            let (all, _) = all_profiles(profiles_dir);
            let spec = all
                .iter()
                .find(|p| p.name == profile)
                .and_then(|p| p.secret.as_ref())
                .and_then(|s| s.verify.as_ref());
            match spec {
                // 没声明 verify 的 profile 直接放行，不是错误
                None => Ok(Response::Verify(VerifyOutcome::Ok)),
                Some(v) => Ok(Response::Verify(verify_with(&v.url, &value, &send_probe))),
            }
        }
        Request::PhoneStatus => Ok(Response::Phone(recover(phone.lock()).clone())),
        // 打真网络（Telegram 的 `getMe`）——界面必须把这条请求丢给后台线程，
        // 同 `VerifySecret` 的道理，见该请求的文档注释。
        Request::PhoneSetToken { token } => {
            let status = match Telegram::new(&token).get_me() {
                Ok(bot) => {
                    // 先验证、验证通过才落盘：跟 `VerifySecret`→`SetSecret`
                    // 那条路径反过来——这里是一条请求做完两件事，但顺序
                    // 上的道理相同，一个不通过的令牌不该写进密钥仓。
                    if let Err(e) = recover(secrets.lock()).set(PHONE_TOKEN_KEY, &token) {
                        return Response::Error(to_code(e));
                    }
                    // 这是一个新令牌——不管上一个令牌配没配过对，这个新的
                    // bot 谁都还没认过，必须清掉旧的持久化主人，否则重启
                    // 之后 `startup_bridge_owner` 会把上一个 bot 的 chat id
                    // 错当成这个新 bot 的主人。
                    let _ = recover(secrets.lock()).remove(PHONE_OWNER_KEY);
                    let status = PhoneStatus {
                        state: crate::proto::PhoneState::WaitingForPairing,
                        bot: Some(bot),
                        owner: None,
                    };
                    // **修复 7（最终整分支 review）。** 必须先写状态槽，
                    // 再起新的 bridge——`replace()` 起的轮询线程立刻开始
                    // 跑，一次跑得很快的失败（网络瞬时不通、令牌被撤销）
                    // 可能在极短时间内就把状态改判成 `Broken`。这行如果
                    // 排在 `replace()` 之后，这次「验证通过」的乐观结果
                    // 会原样覆盖那个更新、更真实的 `Broken`，界面短暂地
                    // 撒谎说「等配对」。反过来，先写后起不会丢真相：
                    // bridge 线程判 `Broken` 时自己会再写一次这个槽，
                    // 谁写得晚谁说了算，不存在覆盖窗口。
                    *recover(phone.lock()) = status.clone();
                    // 令牌验证过、也落盘了——现在真的开始听：不起这个线程，
                    // 用户填完令牌之后就是对着「等配对」发呆，永远等不到
                    // bridge 去认那第一条消息。`owner` 传 `None`：这次填的
                    // 是一个全新的令牌，配对必须重新打开，从这次填完之后
                    // 第一个发消息的人开始认。
                    //
                    // 用 `replace()` 而不是 `spawn()`——如果之前已经有一个
                    // bridge 在跑（比如重新填了一遍令牌），必须先把旧的
                    // 停掉，不然两条轮询线程同时认领同一个 bot 的消息，
                    // 各自配对到不同的人身上（C3）。
                    let ch: Arc<dyn crate::channel::Channel> = Arc::new(Telegram::new(&token));
                    crate::bridge::replace(
                        bridge,
                        ch,
                        phone.clone(),
                        None,
                        persist_owner_closure(secrets.clone()),
                        Some(mgr.clone() as Arc<dyn crate::bridge::SessionWriter>),
                        mgr.journal.path(),
                        mgr.backend(),
                    );
                    // **修复 1（最终整分支 review）。** 用户可能是第一次
                    // 从 `Off` 填令牌——守护进程启动时只在密钥仓里已经有
                    // 令牌的那条路径上装过 `set_event_sink`（见
                    // `run_with_manager`），这次是从零开始配的人必须在
                    // 这里补上，否则 `should_notify` 的第三道门永远判假，
                    // 手机通知装了跟没装一样。重新填一遍令牌（`Bridge`
                    // 已经在跑）的情况下这行是幂等的空操作。
                    mgr.set_event_sink(event_tx.clone());
                    status
                }
                Err(e) => {
                    let status = PhoneStatus {
                        state: crate::proto::PhoneState::Broken(phone_set_token_failure_message(e)),
                        bot: None,
                        owner: None,
                    };
                    *recover(phone.lock()) = status.clone();
                    status
                }
            };
            Ok(Response::Phone(status))
        }
        // 换一台手机：令牌还在，只是把「谁是主人」忘掉，退回等配对。
        // **C2 的修复**：以前这里只改了 `phone` 这个给界面看的缓存，
        // 活着的 `Bridge::owner` 毫不知情，旧主人事实上继续掌握着通道，
        // 新手机永远配不上。现在必须同时：(1) 清掉密钥仓里持久化的主人，
        // 不然下次重启又把旧主人读回来；(2) 直接摸到那个还在跑的 bridge，
        // 让它当场忘掉旧主人，不用重启线程。
        Request::PhoneUnpair => {
            if let Err(e) = recover(secrets.lock()).remove(PHONE_OWNER_KEY) {
                return Response::Error(to_code(e));
            }
            if let Some(h) = recover(bridge.lock()).as_ref() {
                h.unpair();
            }
            let mut st = recover(phone.lock());
            st.owner = None;
            st.state = crate::proto::PhoneState::WaitingForPairing;
            Ok(Response::Phone(st.clone()))
        }
        // 整个关掉：删令牌、状态槽退回 Off。删不掉密钥（文件坏了）不该假装
        // 关成功了——那样用户以为关了，令牌其实还在磁盘上。
        // **C2 的修复**：以前这里完全没碰轮询线程——令牌从磁盘上删掉了，
        // 但内存里那个 `Bridge` 攥着自己的 `Telegram` 克隆继续长轮询，
        // 用户以为关掉了，找到这个用户名的人其实还能继续敲字。现在必须
        // 真的把线程停掉。
        // ——局域网手机端———————————————————————————————————————————
        //
        // 三条都先看 `web` 在不在：`None` = 这条请求是从 HTTP 上来的，
        // 而手机不该能开关自己的入口、更不该问得出那条带令牌的地址。
        // 网页要的那张文案表。**跟别的请求走同一条路**——它以前是
        // `web::routes` 直接取了就发的，那条捷径在中转那一侧走不通
        // （中转手上只有信封，见 `proto.rs` 版本 9 那段注释）。
        Request::WebStrings { lang } => {
            Ok(Response::Strings(crate::web::strings::bundle_for(&lang)))
        }
        // 只从本机 socket 上答，在 `serve` 里就分走了；走到这里的是从 HTTP
        // 上来的。
        Request::MeshStatus
        | Request::MeshLogin
        | Request::MeshJoin { .. }
        | Request::MeshInvite
        | Request::MeshInviteCancel
        | Request::MeshRemove { .. }
        | Request::MeshRename { .. }
        | Request::MeshPeers
        | Request::MeshSend { .. }
        | Request::TaskSend { .. }
        | Request::TaskNew { .. }
        | Request::TaskNews
        | Request::TaskList
        | Request::TaskCancel { .. }
        | Request::TaskDone { .. } => Ok(Response::Error(ErrorCode::BadRequest(
            "Mesh requests are local only".into(),
        ))),
        // 同上：排空只从本机 socket 上答。
        Request::Drain { .. } | Request::DrainStatus { .. } | Request::DrainCancel => Ok(
            Response::Error(ErrorCode::BadRequest("Drain requests are local only".into())),
        ),
        Request::WebStatus => Ok(web_status(web, secrets)),
        Request::WebEnable => Ok(web_enable(
            WEB_BIND,
            web,
            mgr,
            store,
            secrets,
            profiles_dir,
            phone,
            bridge,
            event_tx,
            pairs,
            live,
        )),
        Request::WebDisable => Ok(web_disable(web)),
        Request::PhoneDisable => {
            if let Err(e) = recover(secrets.lock()).remove(PHONE_TOKEN_KEY) {
                return Response::Error(to_code(e));
            }
            let _ = recover(secrets.lock()).remove(PHONE_OWNER_KEY);
            crate::bridge::stop_current(bridge);
            // **修复 1（最终整分支 review）。** 跟 `set_event_sink` 配对的
            // 反操作：手机通知真的关掉了，`should_notify` 的第三道门也该
            // 跟着退回判假，不然这个功能只是表面上关了——`tick()` 还在
            // 为每个会话截屏、往一条现在没有任何消费者会理睬的队列里投
            // 事件，纯属浪费，也让这句「没配手机通知，试都不用试」的
            // 文档承诺继续对不上。
            mgr.clear_event_sink();
            let status = PhoneStatus {
                state: crate::proto::PhoneState::Off,
                bot: None,
                owner: None,
            };
            *recover(phone.lock()) = status.clone();
            Ok(Response::Phone(status))
        }
        Request::PairStart {
            profile,
            opt_in_llm,
        } => {
            let origin = pair_origin(profiles_dir, &profile);
            match origin {
                None => Ok(Response::PairStarted(Err("no_api_base_url".into()))),
                Some(origin) => {
                    let agent = crate::pair_http::agent();
                    match crate::pair_http::start(&origin, &agent) {
                        Err(e) => Ok(Response::PairStarted(Err(e))),
                        Ok(started) => {
                            // 给界面的那一面**不带** `device_code`——
                            // `PairStartedInfo` 的类型本身就装不下它，见它
                            // 上面的注释和 `proto.rs` 那条钉住这件事的测试。
                            let info = PairStartedInfo {
                                user_code: started.user_code.clone(),
                                verify_path: started.verify_path.clone(),
                                expires_in: started.expires_in,
                            };
                            // Ruling 1: `pair_apply::apply` 要的是 dct 的家
                            // 目录，不是 profiles 目录——落盘既可能写
                            // `home/secrets.toml` 也可能写 `home/profiles/`，
                            // 两者是同一个锚下的两个子路径。`profiles_dir`
                            // 本身就是 `home/profiles`（见
                            // `profile::profiles_dir_for_socket`），
                            // 往上退一层就是那个锚。
                            let home = profiles_dir
                                .parent()
                                .map(Path::to_path_buf)
                                .unwrap_or_else(|| profiles_dir.to_path_buf());
                            spawn_pair_poller(
                                &profile,
                                &origin,
                                started,
                                opt_in_llm,
                                pairs.clone(),
                                secrets.clone(),
                                home,
                            );
                            Ok(Response::PairStarted(Ok(info)))
                        }
                    }
                }
            }
        }
        Request::PairPoll {
            profile,
            opt_in_llm,
        } => {
            let pairs = recover(pairs.lock());
            let slot = pairs.get(&profile);
            // 顺带把勾选框的当前值收下——界面每 500ms 发一次这条请求，
            // 学生按 `l` 改的主意就是这么传过来的（见
            // `proto::Request::PairPoll` 的字段注释）。
            //
            // **`fetch_and` 而不是 `store`：`false` 一旦落进来就再也翻不
            // 回去。** 这两条时钟对不齐——界面每 500ms 捎一次当前值，轮询
            // 线程每 250ms 醒一次、网关一回 `approved` 就立刻落盘，所以
            // 落盘那一刻读到的值不保证是学生屏幕上的那个。两个方向都会
            // 抢输，但只有一个方向是不能接受的：默认勾着的那个抢输，学生
            // 停在他看见过、也没有反对过的值上；而**取消勾选抢输，是学生
            // 当面读完代价、明确拒绝了，然后这个拒绝输给了一次网络往返，
            // 之后 dct 照样把他终端上的报错原文发给第三方**。`config.rs`
            // 开头那段隐私边界的全部依据是「有个人当面看着代价点了头」，
            // 一个会输掉的「不」等于没有点头。所以这一格只允许 true→false。
            //
            // 代价是学生取消勾选之后再勾回来，这一次配对不认了。那是可以
            // 接受的：他事后随时能从设置里打开（`llm_optin` 那条路还在），
            // 而反过来那一半是不可逆的——报错原文已经发出去了。
            if let Some(slot) = slot {
                slot.opt_in_llm.fetch_and(opt_in_llm, Ordering::SeqCst);
            }
            Ok(Response::PairTick(
                slot.map(|s| s.tick.clone()).unwrap_or(PairTick::Waiting),
            ))
        }
        Request::PairCancel { profile } => {
            if let Some(slot) = recover(pairs.lock()).remove(&profile) {
                slot.cancel.store(true, Ordering::SeqCst);
            }
            Ok(Response::Ok)
        }
        // `Ok(...)` 包一层是因为这个 match 的返回类型是
        // `anyhow::Result<Response>`：`live_start` 本身不会失败到需要
        // `anyhow::Error` 的地步——校验不过直接答 `Response::Error`。
        Request::LiveStart { ids, names } => Ok(live_start(mgr, live, ids, names)),
        Request::LiveRestage { ids, names } => Ok(live_restage(mgr, live, ids, names)),
        // **答 `Response::Live`，不是 `Response::Ok`。** 界面那一侧
        // （`ui::live::stop_live`）只认 `Response::Live(info)`——它要拿这份
        // 空状态把 `App::live` 清掉，那行压过一切的「● 正在直播」才会消失。
        // 答 `Ok` 的话它落进 `_ =>` 分支：直播真的停了，屏幕却弹「请求失败」
        // 并且继续常驻「正在直播」——屏幕说在播而其实没播，正是 spec 点名
        // 的最危险失败模式的镜像，下一次就没人信那行字了。
        Request::LiveStop => {
            live.stop();
            Ok(Response::Live(live.info()))
        }
        Request::LiveStatus => Ok(Response::Live(live.info())),
        Request::LivePublish { title } => Ok(live_publish(live, secrets, title)),
        // 这里只改意图；`DELETE /live/{id}/public` 由推帧线程发（见 `live.rs`）。
        Request::LiveUnpublish => Ok(match live.unpublish() {
            Some(info) => Response::Live(info),
            None => Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::NotLive)),
        }),
        Request::LivePublishGrant => Ok(match live.grant() {
            Some(g) => Response::LiveGrant(crate::proto::LiveGrantToken(g)),
            None => Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::NotLive)),
        }),
    };
    r.unwrap_or_else(|e| Response::Error(to_code(e)))
}

/// 公开这场直播：用本机存的发布密钥。**密钥从这里进 `LiveState`，不经过任何响应**
/// ——界面进程只知道「填没填」，真正的 `PUT` 由推帧线程发。
///
/// 标题先去首尾空白、再截到中转收得下的长度（按字符，不按字节），理由同路名
/// （`validated_staging`）：超长的话中转回 413，老师看到的是一句「标题太长」
/// 而不是公开成功。先查钥匙再查在不在播：没钥匙时界面该引导去设置页，这句
/// 提示不该被「没在播」盖掉。
fn live_publish(
    live: &Arc<crate::live::LiveState>,
    secrets: &Arc<Mutex<SecretStore>>,
    title: String,
) -> Response {
    let Some(key) = recover(secrets.lock())
        .get(crate::secrets::LIVE_PUBLISH_KEY)
        .map(str::to_string)
    else {
        return Response::Error(ErrorCode::LivePublishKeyMissing);
    };
    let title: String = title
        .trim()
        .chars()
        .take(dct_link::live::MAX_PUBLIC_TITLE_CHARS)
        .collect();
    // 界面在填标题那一步已经拦过空标题（`edit_live_input`），这里是
    // 兜底：正常用户走不到，但协议本身不该允许把「空标题」当成一次
    // 合法的公开意图送进 `LiveState`——不摸直播状态，原样拒掉。
    if title.is_empty() {
        return Response::Error(ErrorCode::BadRequest("标题不能为空".into()));
    }
    match live.publish(title, key) {
        Some(info) => Response::Live(info),
        None => Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::NotLive)),
    }
}

/// 开一场直播：把 `ids` 跟 `names` 拼成 `(id, name)`。`ids`/`names` 条数
/// 对不上直接拒绝：见 `staging_carries_one_name_per_session` 上的注释，
/// 这不是可以将就的输入。
///
/// **`ids` 里有 `mgr` 不认识的会话就整体拒绝，不静默丢弃。** 静默丢的话，
/// 老师上架了三路、屏幕上却只显示两路在播，而他不会知道第三路去哪了——
/// 一个报不出名字的会话消失得悄无声息，比直接拒绝更让人摸不着头脑。
fn live_start(
    mgr: &Arc<SessionManager>,
    live: &Arc<crate::live::LiveState>,
    ids: Vec<u32>,
    names: Vec<String>,
) -> Response {
    // 没有中转就不开播，而且**先于**上架校验：名单再合法，没有地方可推
    // 也是白搭，老师该先知道的是这一件。
    if !live.has_relay() {
        return Response::Error(ErrorCode::LiveRelayNotConfigured);
    }
    match validated_staging(mgr, ids, names) {
        Ok(staged) => Response::Live(live.start(staged)),
        Err(e) => Response::Error(e),
    }
}

/// 改上架名单，**链接一个字都不变**（见 `Request::LiveRestage` 的文档
/// 注释）。校验跟 `live_start` 共用一份——两条路上「什么算一份能用的上架
/// 名单」必须是同一个答案，各写一份就是「一边改了另一边没改」。
///
/// 没在播的时候回 `BadRequest`：没有房间可改。界面本来就只在 `is_live`
/// 为真时才发这条请求，走到这儿说明两侧对「在不在播」的判断岔了，得说出
/// 来，不能悄悄开一场新的直播——那正是这条协议要避免的事。
fn live_restage(
    mgr: &Arc<SessionManager>,
    live: &Arc<crate::live::LiveState>,
    ids: Vec<u32>,
    names: Vec<String>,
) -> Response {
    let staged = match validated_staging(mgr, ids, names) {
        Ok(s) => s,
        Err(e) => return Response::Error(e),
    };
    match live.restage(staged) {
        Some(info) => Response::Live(info),
        // **报码，不组句。** 早先这里是 `BadRequest("LiveRestage：现在没在
        // 播……")`，英文界面上会显示 "dct could not understand that request:
        // LiveRestage：现在没在播……"——正是 `LiveStagingProblem` 这个类型
        // 要根除的那个形状。
        None => Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::NotLive)),
    }
}

/// `LiveStart` / `LiveRestage` 共用的入参校验：把 `ids` 跟 `names` 拼成
/// `(id, name)`，拼不出来就回一个 `ErrorCode::LiveStagingRejected`。
///
/// 回的是 `ErrorCode` 而不是整个 `Response`：`Response` 里最大的那个变体
/// 上百字节，塞进 `Result` 的 `Err` 一侧每次调用都要背着它（clippy 的
/// `result_large_err`），而调用方本来就只会把它包进 `Response::Error`。
///
/// **只报码，不组句**（见 `proto::LiveStagingProblem`）：守护进程不知道
/// 界面用的是哪种语言。码里也不区分是 `LiveStart` 还是 `LiveRestage` 被
/// 拒了——对老师来说这两句话是同一件事（「这份上架名单不能用」），而他按
/// 的是哪个键他自己知道。
fn validated_staging(
    mgr: &Arc<SessionManager>,
    ids: Vec<u32>,
    names: Vec<String>,
) -> Result<Vec<(u32, String)>, ErrorCode> {
    if ids.len() != names.len() {
        return Err(ErrorCode::LiveStagingRejected(
            LiveStagingProblem::NamesMismatch,
        ));
    }
    // **路数的两条边界必须在这里就拦住，不能留给中转。** 中转对空 lanes
    // 和超过 `MAX_LANES` 都回 413，而守护进程这边已经把本地状态设成「在
    // 播」了：推帧线程于是每 `PUSH_INTERVAL` 重试一次、永远被 413 拒、
    // `readiness` 永远停在 `Failed`，老师屏幕上挂着一场根本开不起来的直播
    // ——一个不会自己好转的死循环。取消最后一路（`ids` 空）就是最容易走
    // 到的那条路。
    if ids.is_empty() {
        return Err(ErrorCode::LiveStagingRejected(LiveStagingProblem::Empty));
    }
    if ids.len() > dct_link::live::MAX_LANES {
        return Err(ErrorCode::LiveStagingRejected(LiveStagingProblem::TooMany {
            max: dct_link::live::MAX_LANES,
            got: ids.len(),
        }));
    }
    let known: std::collections::HashSet<u32> = mgr.list().into_iter().map(|s| s.id).collect();
    let missing: Vec<u32> = ids
        .iter()
        .copied()
        .filter(|id| !known.contains(id))
        .collect();
    if !missing.is_empty() {
        return Err(ErrorCode::LiveStagingRejected(
            LiveStagingProblem::UnknownSessions(missing),
        ));
    }
    // 路名截到中转收得下的长度。**截，不拒**：名字是界面或课堂管理台起的，
    // 一个长名字的学生不该让整场直播被中转 413 掉。截短是看得见的——老师面板
    // 上显示的就是带省略号的这个名字。
    let fit = |name: String| {
        let max = dct_link::live::MAX_LANE_NAME_CHARS;
        if name.chars().count() <= max {
            name
        } else {
            let mut short: String = name.chars().take(max - 1).collect();
            short.push('…');
            short
        }
    };
    Ok(ids.into_iter().zip(names.into_iter().map(fit)).collect())
}

/// `PhoneSetToken` 打 `getMe` 没成功时，给用户看的那句人话。**这里就是
/// 那句「已经成文的人话」被写出来的地方**——`PhoneState::Broken` 的文档
/// 注释说的就是这个函数：拼这句话的人绝不能把 `token`/`ChannelError` 的
/// 原始内容带进去。`ui::phone::status_line`/`next_step` 出于防御性根本
/// 不读这个字符串（见那两个函数的注释），所以这里的措辞今天还传不到
/// 屏幕上，但契约先立在这——哪天那两个函数改成读它，这条契约不能补。
/// 手机端只从本机 socket 上开关。从 HTTP 上来的（`web` 是 `None`）一律
/// 当成"没这回事"——不解释、不区分，跟 `web::serve` 那边 401 不给理由是
/// 同一条规矩。
fn web_refused() -> Response {
    Response::Error(ErrorCode::BadRequest(
        "WebStatus/WebEnable/WebDisable".into(),
    ))
}

fn web_info(port: Option<u16>, token: &str) -> WebInfo {
    let Some(port) = port else {
        return WebInfo {
            on: false,
            url: None,
            address_unknown: false,
        };
    };
    match crate::web::lan_ip() {
        // 令牌放 fragment，不放查询串：查询串会进浏览器历史和任何中间日志，
        // fragment 根本不上行（见 `web::is_public` 和网页里那段 claimToken）。
        Some(ip) => WebInfo {
            on: true,
            url: Some(format!("http://{ip}:{port}/#t={token}")),
            address_unknown: false,
        },
        None => WebInfo {
            on: true,
            url: None,
            address_unknown: true,
        },
    }
}

fn web_status(
    web: Option<&Arc<Mutex<Option<crate::web::Server>>>>,
    secrets: &Arc<Mutex<SecretStore>>,
) -> Response {
    let Some(web) = web else { return web_refused() };
    let port = recover(web.lock()).as_ref().map(|s| s.addr().port());
    if port.is_none() {
        return Response::Web(WebInfo {
            on: false,
            url: None,
            address_unknown: false,
        });
    }
    // 已经开着，说明令牌早就有了；拿不到就退回"地址算不出来"，
    // 不为了显示状态去生成一个新令牌（那会把已经配过的手机踢下线）。
    let token = recover(secrets.lock())
        .get(crate::secrets::WEB_TOKEN_KEY)
        .unwrap_or_default()
        .to_string();
    Response::Web(web_info(port, &token))
}

/// 生产环境监听哪儿：**所有网卡**，端口交给系统挑。
///
/// 绑回环手机就够不着——那正是这个功能的全部意义。写死端口只会在它被占用的
/// 那天变成一句没人看得懂的失败。
///
/// **在 Windows 和 macOS 上，第一次绑这个地址会弹一个防火墙授权框**，而
/// 系统在用户点之前会把这次调用按住。所以：测试一律绑 `127.0.0.1`
/// （见 `web_enable` 的 `bind` 参数），否则每次跑测试都要有人去点一下弹窗，
/// 在 CI 上则是一次五秒起步的超时。**这不是测试在绕过什么**——绑哪个地址
/// 本来就是调用方的决定，`web::serve` 收的就是一个已经绑好的监听器。
const WEB_BIND: &str = "0.0.0.0:0";

#[allow(clippy::too_many_arguments)]
fn web_enable(
    bind: &str,
    web: Option<&Arc<Mutex<Option<crate::web::Server>>>>,
    mgr: &Arc<SessionManager>,
    store: &Arc<Mutex<Store>>,
    secrets: &Arc<Mutex<SecretStore>>,
    profiles_dir: &Path,
    phone: &Arc<Mutex<PhoneStatus>>,
    bridge: &Arc<Mutex<Option<crate::bridge::BridgeHandle>>>,
    event_tx: &std::sync::mpsc::Sender<Event>,
    pairs: &Arc<Mutex<PairTable>>,
    live: &Arc<crate::live::LiveState>,
) -> Response {
    let Some(web) = web else { return web_refused() };
    let mut slot = recover(web.lock());
    if let Some(running) = slot.as_ref() {
        // 已经开着就照实回答，不重开——重开会换端口，而用户手机上那个
        // 已经打开的页面会突然连不上，且没有任何提示。
        let token = recover(secrets.lock())
            .get(crate::secrets::WEB_TOKEN_KEY)
            .unwrap_or_default()
            .to_string();
        return Response::Web(web_info(Some(running.addr().port()), &token));
    }

    let mut guard = recover(secrets.lock());
    let token = match crate::web::ensure_token(&mut guard) {
        Ok(t) => t,
        Err(e) => return Response::Error(to_code(e)),
    };
    drop(guard);

    let listener = match std::net::TcpListener::bind(bind) {
        Ok(l) => l,
        Err(e) => return Response::Error(to_code(anyhow::anyhow!("{e}"))),
    };

    // **HTTP 那一路走的是同一个 `handle`**，只是 `web` 传 `None`。
    // 另写一份分派等于养出第二套真相，而手机看到的东西必须跟桌面一致。
    let (m, s, sec, pd, ph, br, et, pr, lv) = (
        mgr.clone(),
        store.clone(),
        secrets.clone(),
        profiles_dir.to_path_buf(),
        phone.clone(),
        bridge.clone(),
        event_tx.clone(),
        pairs.clone(),
        live.clone(),
    );
    let dispatch =
        move |req: Request| handle(req, &m, &s, &sec, &pd, &ph, &br, &et, None, &pr, &lv, Origin::Http);
    let routes = crate::web::routes::Routes::new(Arc::new(dispatch));
    let server = crate::web::serve(listener, token.clone(), Arc::new(routes));
    let port = server.addr().port();
    *slot = Some(server);
    Response::Web(web_info(Some(port), &token))
}

fn web_disable(web: Option<&Arc<Mutex<Option<crate::web::Server>>>>) -> Response {
    let Some(web) = web else { return web_refused() };
    if let Some(server) = recover(web.lock()).take() {
        server.stop();
    }
    Response::Web(WebInfo {
        on: false,
        url: None,
        address_unknown: false,
    })
}

/// 配对用哪个 origin：从这个 profile 的 `[api].base_url` 里取，**只取 origin**。
/// 这是整条流程的信任锚——它随仓库发布，不来自网络（spec 里那段
/// 「origin 是信任锚，路径是配置」）。
///
/// `pub(crate)`：`ui::pair_view` 也要用它，而且必须用**同一个函数**——
/// 界面进程独立算一遍 origin 正是「不信线上答复」这条安全属性的落点
/// （`PairStartedInfo` 连一个 origin 字段都没有），两边分别抄一份逻辑
/// 只会在某一天悄悄漂开，那时候这条安全属性就名存实亡了。
pub(crate) fn pair_origin(profiles_dir: &Path, profile: &str) -> Option<String> {
    let (all, _) = all_profiles(profiles_dir);
    let base = all
        .iter()
        .find(|p| p.name == profile)?
        .api
        .as_ref()?
        .base_url
        .clone();
    let rest = base.split_once("://")?;
    let host = rest.1.split('/').next()?;
    Some(format!("{}://{}", rest.0, host))
}

/// 轮询线程一次迭代的核心逻辑，从 `spawn_pair_poller` 里抽出来，为的是
/// 不起线程、不打真网络就能测「取消到达之后这里绝不会再落盘」这条属性。
///
/// 返回 `None` 表示这次迭代不该在任何地方留下痕迹——`pairs` 表不写、钥匙
/// 也不写：`send` 阻塞的那段时间（真实世界里是最多 `pair_http::TIMEOUT`
/// 那么久的一次 HTTP 等待）足够让 `PairCancel` 落地、把表项删掉，如果
/// 这次迭代还是照常把 tick 写回去或者把钥匙落盘，学生按了 Esc 却什么都
/// 没被取消——`Some(tick)` 的调用方因此也不该在 `None` 时碰 `pairs` 表。
fn pair_poll_once(
    machine: &mut crate::pair::Machine,
    now: std::time::Instant,
    cancel: &AtomicBool,
    send: &dyn Fn(&str) -> Result<crate::pair::Poll, String>,
    apply: &dyn Fn(&crate::pair::Approved) -> Result<crate::pair_apply::Ready, String>,
) -> Option<PairTick> {
    let tick = machine.step(now, send);
    // **取消要在这里再查一次，不能只信循环开头那次。** 从那次检查到这里，
    // 线程至少睡了 250ms，`send`（真实实现里就是一次 HTTP 请求）还可能
    // 又花了最多 `pair_http::TIMEOUT` 那么久——`PairCancel` 落在这段窗口
    // 里的话，标志已经置上、表项已经从 `pairs` 里删掉，而这条线程如果
    // 对着一张已经不存在的表项继续往下写，学生看到的就是"取消了"而实际
    // 什么都没停。
    if cancel.load(Ordering::SeqCst) {
        return None;
    }
    Some(match tick {
        crate::pair::Tick::Waiting => PairTick::Waiting,
        crate::pair::Tick::Expired { retryable, message } => {
            PairTick::Expired { retryable, message }
        }
        crate::pair::Tick::Failed(e) => PairTick::Failed(e),
        crate::pair::Tick::Done(a) => {
            // **取消要在这里再查一次，不能只在循环开头查。** 那一次检查之
            // 后，线程还要睡 250ms、再花最多 `pair_http::TIMEOUT` 等一个
            // HTTP 响应——`PairCancel` 落在这段窗口里的话，标志已经置上、
            // 表项已经删掉，而这条线程照样会把钥匙写进 secrets。学生按了
            // Esc，以为什么都没发生。
            //
            // 网关那边这把钥匙已经标成 claimed 了，所以这里放弃它是真的
            // 放弃：那正是取消该有的语义，不是遗憾的副作用。
            if cancel.load(Ordering::SeqCst) {
                return None;
            }
            match apply(&a) {
                Ok(ready) => PairTick::Done {
                    anthropic_ready: ready.anthropic,
                    openai_ready: ready.openai,
                    // 报的是 `apply` 真的做了什么，不是勾选框的值——
                    // 见 `pair_apply::Ready::llm_written`。
                    llm_written: ready.llm_written,
                },
                Err(e) => PairTick::Failed(e),
            }
        }
    })
}

/// 起一条配对的后台轮询线程，登记进 `pairs` 表。
///
/// `home` 是 dct 的家目录（`socket.parent()`）——`pair_apply::apply` 既要往
/// `home/secrets.toml` 写钥匙，也要往 `home/pair-models.toml` 写模型名，
/// 两者是同一个锚下的两个子路径，跟 `secrets_path_for_socket` 用的是同一个
/// 锚，才能让测试按 socket 隔离。（模型名不写进 `home/profiles/`：一份
/// user-dir profile 会整份替换内置的那份，而 `Profile.command` 没有 serde
/// 默认值，半份 profile 根本解析不出来——这条路已经在 Task 4 里被否掉了。）
#[allow(clippy::too_many_arguments)]
fn spawn_pair_poller(
    profile: &str,
    origin: &str,
    started: crate::pair::Started,
    opt_in_llm: bool,
    pairs: Arc<Mutex<PairTable>>,
    secrets: Arc<Mutex<SecretStore>>,
    home: PathBuf,
) {
    let cancel = Arc::new(AtomicBool::new(false));
    let opt_in_llm = Arc::new(AtomicBool::new(opt_in_llm));
    // **顶掉一条旧配对就要先把它停了。** 这张表一个 profile 只有一格，
    // 学生按 `r` 重来（或者界面超时之后重发一条 `PairStart`）时，
    // `insert` 会把上一条的 `PairSlot` 悄悄丢掉——而那条的轮询线程还活着，
    // 它的取消标志刚刚跟着 `PairSlot` 一起消失，从此没有任何人握着它。
    // 那条孤儿线程会接着打网关，可能在学生早已取消之后还把一把钥匙写进
    // secrets，还会把自己的 tick 写进这一格（`get_mut(&profile)` 认的是
    // profile 名，不是线程），让新的一条读到旧的状态。置上标志，
    // 让它自己在下一次循环开头退出——`PairCancel` 走的是同一条路。
    if let Some(old) = recover(pairs.lock()).insert(
        profile.to_string(),
        PairSlot {
            started: started.clone(),
            tick: PairTick::Waiting,
            opt_in_llm: opt_in_llm.clone(),
            cancel: cancel.clone(),
        },
    ) {
        old.cancel.store(true, Ordering::SeqCst);
    }
    let (profile, origin) = (profile.to_string(), origin.to_string());
    std::thread::spawn(move || {
        let agent = crate::pair_http::agent();
        let mut machine = crate::pair::Machine::new(started, std::time::Instant::now());
        loop {
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            // 短睡是为了让 `PairCancel` 响应得快——真正「到点才发」由
            // `Machine::step` 自己判断，睡多短都不会多打一次网络。
            std::thread::sleep(Duration::from_millis(250));
            let send = |dc: &str| crate::pair_http::poll(&origin, dc, &agent);
            let apply = |a: &crate::pair::Approved| {
                // 落盘在这里做完，钥匙不过 socket。**勾选框的值在这一刻
                // 才读**，不是起步那一刻：学生是在看见那行文案之后才决定
                // 的，`PairPoll` 一路把他的最新答案捎到了这一格。
                crate::pair_apply::apply(a, &home, &secrets, opt_in_llm.load(Ordering::SeqCst))
            };
            let now = std::time::Instant::now();
            let projected = match pair_poll_once(&mut machine, now, &cancel, &send, &apply) {
                Some(p) => p,
                // 取消在这次迭代里追上了我们：`pair_poll_once` 的文档注释
                // 说得很清楚，这种情况下什么都不该写，直接退出线程。
                None => return,
            };
            let done = !matches!(projected, PairTick::Waiting);
            if let Some(slot) = recover(pairs.lock()).get_mut(&profile) {
                slot.tick = projected;
            }
            if done {
                return;
            }
        }
    });
}

fn phone_set_token_failure_message(e: ChannelError) -> String {
    match e {
        ChannelError::BadToken => {
            "这个令牌用不了，去 BotFather 那边确认一下，重新粘贴一遍".to_string()
        }
        ChannelError::Unreachable => "连不上 Telegram，检查一下网络，然后重试".to_string(),
        ChannelError::Malformed => "Telegram 的回应读不懂，稍后再试一次".to_string(),
    }
}

/// 把内部错误还原成给界面的码。`downcast` 拿不到码的，说明这条路径还没归类——
/// 照抄原文走 `Internal`，界面原样显示。这样迁移可以一条一条来，不必等到
/// 每一条都归好类才敢合并。
fn to_code(e: anyhow::Error) -> ErrorCode {
    match e.downcast::<crate::proto::CodedError>() {
        Ok(c) => c.0,
        Err(e) => ErrorCode::Internal(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_skill_installer_only_runs_for_the_default_socket() {
        let d = Path::new("/home/u/.dct/daemon.sock");
        assert!(should_install_skill(d, d));
        assert!(!should_install_skill(Path::new("/tmp/t/x.sock"), d));
    }

    use super::*;
    use std::time::Instant;

    /// 大多数 `handle()` 测试根本不关心手机通知，就是要传一个空壳槽。
    fn test_phone() -> Arc<Mutex<PhoneStatus>> {
        Arc::new(Mutex::new(PhoneStatus {
            state: PhoneState::Off,
            bot: None,
            owner: None,
        }))
    }

    /// 同上——大多数测试不关心手机通知，`bridge` 槽给个空的就行。
    fn test_bridge() -> Arc<Mutex<Option<crate::bridge::BridgeHandle>>> {
        Arc::new(Mutex::new(None))
    }

    /// 同上——大多数测试不关心配对，给一张空表就行。
    fn test_pairs() -> Arc<Mutex<PairTable>> {
        Arc::new(Mutex::new(BTreeMap::new()))
    }

    /// 同上——大多数测试不关心直播，给一个空槽就行。
    fn test_live() -> Arc<crate::live::LiveState> {
        Arc::new(crate::live::LiveState::new("https://x".to_string()))
    }

    fn test_pair_started() -> crate::pair::Started {
        crate::pair::Started {
            device_code: "d".into(),
            user_code: "HJ4K-9QTZ".into(),
            verify_path: "/pair".into(),
            interval: 0, // 0 秒间隔：测试里第一次 `step` 就该到点发请求
            expires_in: 900,
        }
    }

    fn test_approved() -> crate::pair::Poll {
        crate::pair::Poll::Approved {
            api_key: "sk-live".into(),
            models: crate::pair::Models::default(),
            platforms: Default::default(),
            quota: None,
        }
    }

    /// **Critical 回归测试。** 取消如果只在循环开头查一次，`send`（真实
    /// 世界里是一次可能耗时 `pair_http::TIMEOUT` 的 HTTP 请求）返回的
    /// 那一刻，取消标志即使已经在这段时间里被置上，旧代码也会视而不见，
    /// 照常把 `Tick::Done` 落盘——学生按了 Esc，钥匙还是被写了下去。
    ///
    /// 这里用 `send` 闭包本身去模拟"取消恰好在等待网络响应期间到达"：
    /// `send` 被调用时才把标志置上，紧接着返回 `Approved`，也就是最坏的
    /// 那种时序——`pair_poll_once` 必须在这之后、落盘之前再查一次，
    /// 发现已取消就直接放弃，`apply` 一次都不该被调用。
    #[test]
    fn a_cancel_that_lands_while_waiting_on_the_network_wins_over_a_pending_approval() {
        let t0 = std::time::Instant::now();
        let cancel = AtomicBool::new(false);
        let mut machine = crate::pair::Machine::new(test_pair_started(), t0);
        let applied = std::cell::Cell::new(false);
        let send = |_: &str| {
            // 时序：`Machine::step` 已经决定要发这次请求，`send` 正在
            // "打网络"——这一刻用户按了 Esc。
            cancel.store(true, Ordering::SeqCst);
            Ok(test_approved())
        };
        let apply = |_: &crate::pair::Approved| {
            applied.set(true);
            Ok(crate::pair_apply::Ready {
                anthropic: true,
                openai: true,
                llm_written: false,
            })
        };

        // t0 + 1s：`test_pair_started` 的 `interval` 被 `Machine::new` 夹到
        // 最小 1 秒，这里让时间过了到点，`step` 才会真的调用 `send`。
        let due = t0 + Duration::from_secs(1);
        let result = pair_poll_once(&mut machine, due, &cancel, &send, &apply);

        assert!(result.is_none(), "取消之后这次迭代不该产生任何 tick");
        assert!(!applied.get(), "取消之后绝不能把钥匙落盘");
    }

    /// 对照组：没有取消的话，`Tick::Done` 照常落盘、照常报 `Done`——
    /// 免得上面那条测试是靠一个永远返回 `None` 的桩糊弄过去的。
    #[test]
    fn without_a_cancel_an_approval_is_applied_and_reported() {
        let t0 = std::time::Instant::now();
        let cancel = AtomicBool::new(false);
        let mut machine = crate::pair::Machine::new(test_pair_started(), t0);
        let applied = std::cell::Cell::new(false);
        let send = |_: &str| Ok(test_approved());
        let apply = |_: &crate::pair::Approved| {
            applied.set(true);
            Ok(crate::pair_apply::Ready {
                anthropic: true,
                openai: false,
                llm_written: false,
            })
        };

        let due = t0 + Duration::from_secs(1);
        let result = pair_poll_once(&mut machine, due, &cancel, &send, &apply);

        assert!(applied.get(), "没取消就该落盘");
        match result {
            Some(PairTick::Done {
                anthropic_ready,
                openai_ready,
                ..
            }) => {
                assert!(anthropic_ready);
                assert!(!openai_ready);
            }
            other => panic!("该是 Done，实际 {other:?}"),
        }
    }

    /// 取消也要能拦住一个已经跑到终态、但还没写回 `pairs` 表的 tick——
    /// 不止拦落盘，普通的 `Expired`/`Failed` 同样不该在取消之后被写回去，
    /// 不然界面已经关掉的那个屏幕会看见一个它没资格再看见的终态。
    #[test]
    fn a_cancel_also_suppresses_a_stale_terminal_tick_that_is_not_an_approval() {
        let t0 = std::time::Instant::now();
        let cancel = AtomicBool::new(false);
        let mut machine = crate::pair::Machine::new(test_pair_started(), t0);
        let send = |_: &str| {
            cancel.store(true, Ordering::SeqCst);
            Ok(crate::pair::Poll::Denied)
        };
        let apply = |_: &crate::pair::Approved| panic!("denied 不该走到 apply");

        let due = t0 + Duration::from_secs(1);
        let result = pair_poll_once(&mut machine, due, &cancel, &send, &apply);

        assert!(result.is_none(), "取消之后即使是普通终态也不该写回表");
    }

    /// **顶掉一格就要停掉住在那一格里的线程。** 一个 profile 只有一格：
    /// 学生按 `r` 重来、或者界面 5 秒超时之后重发一条 `PairStart`，第二次
    /// `spawn_pair_poller` 会 `insert` 到同一个键上，第一条的 `PairSlot`
    /// （连同唯一一份取消标志）就这么没了，而它的线程还活着——它会接着打
    /// 网关、可能在学生取消之后还落一把钥匙，还会把自己的 tick 写进这一格
    /// 让新的一条读到旧状态。
    ///
    /// origin 指着一个必然拒绝连接的地址，两条线程都会很快自己失败退出；
    /// 这条测试要的不是它们的结局，是**第一条的取消标志被置上了**——那正是
    /// 它自己会在下一次循环开头看见并退出的信号。
    #[test]
    fn starting_a_second_pairing_cancels_the_poller_it_displaces() {
        let pairs = test_pairs();
        let home = tempfile::tempdir().unwrap();
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &home.path().join("secrets.toml"),
        )));
        // 端口 1 上不会有人监听——两条线程都会立刻拿到 connection refused。
        let origin = "http://127.0.0.1:1";

        spawn_pair_poller(
            "dc",
            origin,
            test_pair_started(),
            false,
            pairs.clone(),
            secrets.clone(),
            home.path().to_path_buf(),
        );
        let first = recover(pairs.lock())
            .get("dc")
            .expect("第一条该在表里")
            .cancel
            .clone();
        assert!(!first.load(Ordering::SeqCst), "前提：第一条还没被取消");

        spawn_pair_poller(
            "dc",
            origin,
            test_pair_started(),
            false,
            pairs,
            secrets,
            home.path().to_path_buf(),
        );

        assert!(
            first.load(Ordering::SeqCst),
            "被顶掉的那条轮询线程成了孤儿：没有任何人还握着它的取消标志"
        );
    }

    /// `handle()` 现在要求一个 `event_tx`（修复 1：`PhoneSetToken` 成功时
    /// 要能重新调用 `set_event_sink`）——大多数测试不关心手机通知，给一个
    /// 没人接收的 channel 就够了，`send()` 本身不会因为没有接收端而失败。
    fn test_event_tx() -> std::sync::mpsc::Sender<Event> {
        std::sync::mpsc::channel().0
    }

    /// 一个不碰网络、光靠自己字段回答问题的假渠道——测试"重启到底认不
    /// 认得持久化的 owner"这条链路用，永远不该真的被轮询/发送触发到
    /// 网络（`start_phone_bridge` 只把它交给 `Bridge`，`Bridge::new` 里
    /// 不会立刻调用它，真正调用发生在后台线程，跟这些测试的同步断言
    /// 无关）。
    struct StubChannel;
    impl crate::channel::Channel for StubChannel {
        fn send(&self, _to: i64, _text: &str) -> Result<crate::channel::MsgId, ChannelError> {
            panic!("这条测试链路不该真的发消息")
        }
        fn poll(
            &self,
            _timeout: Duration,
        ) -> std::result::Result<Vec<crate::channel::Incoming>, ChannelError> {
            panic!("这条测试链路不该真的打网络轮询")
        }
        fn get_me(&self) -> std::result::Result<String, ChannelError> {
            panic!("这条测试链路不该真的打网络验证令牌")
        }
        fn drain(&self, _timeout: Duration) -> std::result::Result<usize, ChannelError> {
            panic!("这条测试链路不该真的打网络清空积压")
        }
    }

    /// 造一个首次 git checkpoint 慢到能测出来的仓库。手法照抄
    /// `tests/concurrency.rs` 的 `init_big_repo`，慢从哪来见那边的注释。
    fn init_big_repo(path: &Path, n: usize) {
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(path)
                .output()
                .unwrap();
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::create_dir_all(path.join("files")).unwrap();
        for i in 0..n {
            std::fs::write(
                path.join("files").join(format!("f{i}.txt")),
                format!("{i}\n"),
            )
            .unwrap();
        }
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "init"]);
        // 慢靠 git 的 clean filter 造出来，不靠文件多——理由见
        // `tests/concurrency.rs` 里同名函数末尾那段。
        std::fs::write(path.join(".gitattributes"), "files/* filter=dct-slow\n").unwrap();
        run(&["config", "filter.dct-slow.clean", "sleep 0.05; cat"]);
    }

    fn init_repo(path: &Path) {
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(path)
                .output()
                .unwrap();
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(path.join("a.txt"), "hi\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "init"]);
    }

    fn rec(dir: &Path, profile: &str) -> crate::last_sessions::RecordedSession {
        crate::last_sessions::RecordedSession {
            dir: dir.to_path_buf(),
            profile: profile.to_string(),
            last_active: 1,
            ..Default::default()
        }
    }

    /// **一条坏记录不能连累其它接得回来的会话。** 目录已经不在了的那条
    /// 该被跳过（带一句能读懂的理由），同一批里目录还在的那条要照常
    /// 恢复出来。
    #[test]
    fn a_missing_directory_is_skipped_not_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let alive = tmp.path().join("alive");
        std::fs::create_dir(&alive).unwrap();
        init_repo(&alive);
        let gone = tmp.path().join("gone-project"); // 从没建过，目录不存在

        let mgr = SessionManager::new();
        let all = vec![fake_agent()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let records = vec![
            rec(&gone, "daemon-lock-fake"),
            rec(&alive, "daemon-lock-fake"),
        ];
        let skips = restore_last_sessions(&records, &all, &secrets, &mgr);

        assert_eq!(skips.len(), 1, "只有一条该被跳过：{skips:?}");
        match &skips[0] {
            crate::proto::WarningCode::SessionResumeSkipped { dir, reason, .. } => {
                assert_eq!(
                    dir,
                    &gone.display().to_string(),
                    "跳过的理由要点名是哪个目录"
                );
                assert_eq!(*reason, crate::proto::SessionResumeSkipReason::DirGone);
            }
            other => panic!("应当是 SessionResumeSkipped：{other:?}"),
        }
        assert_eq!(mgr.list().len(), 1, "目录还在的那条要恢复出来");
        assert_eq!(mgr.list()[0].dir, alive.display().to_string());
    }

    /// 同样的道理，profile 被用户删掉了（比如以前装过又卸载、或者磁盘上
    /// 的自定义 profile 文件被删了）也只是跳过这一条。
    #[test]
    fn a_removed_profile_is_skipped_not_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        init_repo(&proj);

        let mgr = SessionManager::new();
        let all: Vec<Profile> = vec![]; // 空：这个 profile 已经不认识了
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let records = vec![rec(&proj, "no-longer-exists")];
        let skips = restore_last_sessions(&records, &all, &secrets, &mgr);

        assert_eq!(skips.len(), 1);
        match &skips[0] {
            crate::proto::WarningCode::SessionResumeSkipped {
                profile, reason, ..
            } => {
                assert_eq!(profile, "no-longer-exists");
                assert_eq!(*reason, crate::proto::SessionResumeSkipReason::ProfileGone);
            }
            other => panic!("应当是 SessionResumeSkipped：{other:?}"),
        }
        assert!(mgr.list().is_empty(), "没恢复出任何会话");
    }

    /// **钉住 review 之后补上的修复**：开局提示里明明白白显示了这个会话
    /// 的名字，`create_resuming` 却不把它接回去的话，用户刚看完一份带
    /// 名字的清单，回头看到的却是一个没名字的空槽——提示立刻穿帮。
    #[test]
    fn restoring_a_session_reapplies_its_recorded_tag() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        init_repo(&proj);

        let mgr = SessionManager::new();
        let all = vec![fake_agent()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let mut r = rec(&proj, "daemon-lock-fake");
        r.tag = "修登录白屏".to_string();
        let skips = restore_last_sessions(&[r], &all, &secrets, &mgr);

        assert!(skips.is_empty(), "这条该恢复成功：{skips:?}");
        let list = mgr.list();
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].tag, "修登录白屏",
            "恢复出来的会话要带着记录里的名字，不能是空槽"
        );
    }

    /// claude×2 撞车：只有活得最晚的那个真的带 `--continue`。这条测试
    /// 走的是 `restore_last_sessions` 的完整路径——分组判定
    /// （`last_sessions::group_for_resume`）+ 真的用 `create_resuming`
    /// 把参数接上去，用探针 profile 直接从屏幕上读出接没接。
    #[test]
    fn restoring_two_claude_sessions_in_one_dir_only_continues_the_newer_one() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();

        let probe = Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "resume-probe"
            command = ["/bin/sh", "-c", "printf 'ARGS=[%s]\n' \"$*\"; sleep 5", "--"]
            is_agent = false
            resume_args = ["marker-arg"]
            "#,
        ))
        .unwrap();
        let all = vec![probe];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let mut older = rec(&proj, "resume-probe");
        older.last_active = 100;
        let mut newer = rec(&proj, "resume-probe");
        newer.last_active = 200;

        let mgr = SessionManager::new();
        let lines = restore_last_sessions(&[older, newer], &all, &secrets, &mgr);
        assert!(lines.is_empty(), "两条都该恢复成功：{lines:?}");

        let ids: Vec<u32> = mgr.list().iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), 2);

        let deadline = Instant::now() + Duration::from_secs(5);
        let (mut with_marker, mut without_marker);
        loop {
            with_marker = ids
                .iter()
                .filter(|&&id| mgr.screen_text_for_test(id).contains("ARGS=[marker-arg]"))
                .count();
            without_marker = ids
                .iter()
                .filter(|&&id| mgr.screen_text_for_test(id).contains("ARGS=[]"))
                .count();
            if with_marker + without_marker == 2 {
                break;
            }
            assert!(Instant::now() < deadline, "两个探针都该有输出了");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(with_marker, 1, "只能有一个真的接上了 --continue 式的参数");
        assert_eq!(without_marker, 1, "另一个必须老老实实开一个新的");
    }

    fn echo_id_probe() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "echo-id"
            command = ["/bin/sh", "-c", "echo \"ARGS $*\"; sleep 30", "sh"]
            is_agent = false
            resume_args = ["--continue"]
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap()
    }

    /// 等到每个会话屏幕上都出现了 `ARGS` 那一行，返回各自的屏幕文本。
    fn wait_for_args(mgr: &SessionManager, ids: &[u32]) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let texts: Vec<String> = ids.iter().map(|&id| mgr.screen_text_for_test(id)).collect();
            if texts.iter().all(|t| t.contains("ARGS")) {
                return texts;
            }
            assert!(Instant::now() < deadline, "探针没全出来：{texts:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// 同目录同 profile 的两条记录，各自带着对话 id：各接各的，谁都不走
    /// `--continue`——这正是「同目录多会话只接得回一个」那个老毛病的解法。
    #[test]
    fn restore_prefers_conversation_id_over_continue_grouping() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![echo_id_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let mut a = rec(&proj, "echo-id");
        a.last_active = 100;
        a.conversation_id = Some("a".into());
        let mut b = rec(&proj, "echo-id");
        b.last_active = 200;
        b.conversation_id = Some("b".into());

        let mgr = SessionManager::new();
        let skips = restore_last_sessions(&[a, b], &all, &secrets, &mgr);
        assert!(skips.is_empty(), "{skips:?}");

        let ids: Vec<u32> = mgr.list().iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), 2);
        let texts = wait_for_args(&mgr, &ids);
        assert_eq!(
            texts
                .iter()
                .filter(|t| t.contains("ARGS --resume a"))
                .count(),
            1
        );
        assert_eq!(
            texts
                .iter()
                .filter(|t| t.contains("ARGS --resume b"))
                .count(),
            1
        );
        assert!(texts.iter().all(|t| !t.contains("--continue")), "{texts:?}");
        let mut convs: Vec<Option<String>> =
            ids.iter().map(|&id| mgr.conversation_of(id)).collect();
        convs.sort();
        assert_eq!(convs, vec![Some("a".to_string()), Some("b".to_string())]);
    }

    /// 旧清单（没记 id）：照旧只让最近用过的那条带 `--continue`；另一条
    /// 老老实实开新对话，而且这回就领到一个 id，下次重启能按 id 接回。
    #[test]
    fn restore_without_conversation_id_falls_back_to_continue_grouping() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![echo_id_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let mut older = rec(&proj, "echo-id");
        older.last_active = 100;
        let mut newer = rec(&proj, "echo-id");
        newer.last_active = 200;

        let mgr = SessionManager::new();
        let skips = restore_last_sessions(&[older, newer], &all, &secrets, &mgr);
        assert!(skips.is_empty(), "{skips:?}");

        let ids: Vec<u32> = mgr.list().iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), 2);
        let texts = wait_for_args(&mgr, &ids);
        let continued: Vec<usize> = (0..2)
            .filter(|&i| texts[i].contains("ARGS --continue"))
            .collect();
        assert_eq!(continued.len(), 1, "只能有一条带 --continue：{texts:?}");
        let fresh = 1 - continued[0];
        assert_eq!(mgr.conversation_of(ids[continued[0]]), None);
        let conv = mgr
            .conversation_of(ids[fresh])
            .expect("新开的那条该领到 id");
        assert!(
            texts[fresh].contains(&format!("ARGS --session-id {conv}")),
            "{texts:?}"
        );
    }

    /// 按 id 接回就立刻退出的探针（模拟 claude「找不到这段对话」）；
    /// 新开（`--session-id`）则正常活着。
    fn gone_probe() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "gone-probe"
            command = ["/bin/sh", "-c", "if [ \"$1\" = --resume ]; then echo gone; exit 1; fi; echo \"ARGS $*\"; sleep 30", "sh"]
            is_agent = false
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap()
    }

    /// 起来就显示 IDLE、之后原样回显输入的探针（能按 id 接回）。
    fn idle_echo_probe() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "idle-echo"
            command = ["/bin/sh", "-c", 'stty -icanon; printf "IDLE\n"; cat', "sh"]
            is_agent = false
            idle_pattern = "IDLE"
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap()
    }

    /// 接回时马上退出（对话没了）、新开时显示 IDLE 的探针。
    fn gone_idle_probe() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "gone-idle"
            command = ["/bin/sh", "-c", 'if [ "$1" = --resume ]; then echo gone; exit 1; fi; stty -icanon; printf "IDLE\n"; cat', "sh"]
            is_agent = false
            idle_pattern = "IDLE"
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap()
    }

    /// 测试里没有主循环替我们 `tick()`，起一个临时的。
    struct Ticker(Arc<std::sync::atomic::AtomicBool>);
    impl Ticker {
        fn start(mgr: &Arc<SessionManager>) -> Ticker {
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (m, s) = (mgr.clone(), stop.clone());
            std::thread::spawn(move || {
                while !s.load(std::sync::atomic::Ordering::SeqCst) {
                    m.tick();
                    std::thread::sleep(Duration::from_millis(30));
                }
            });
            Ticker(stop)
        }
    }
    impl Drop for Ticker {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn restore_queues_continue_for_interrupted_sessions_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (pa, pb) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir(&pa).unwrap();
        std::fs::create_dir(&pb).unwrap();
        let all = vec![idle_echo_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut a = rec(&pa, "idle-echo");
        a.conversation_id = Some("a".into());
        a.interrupted = true;
        let mut b = rec(&pb, "idle-echo");
        b.conversation_id = Some("b".into());

        let mgr = Arc::new(SessionManager::new());
        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let (skips, _, notes) = restore_sessions(&[a, b], &all, &secrets, &mgr);
        assert!(skips.is_empty(), "{skips:?}");
        assert_eq!(notes.len(), 1, "只有被打断的那条要投递");
        let _tick = Ticker::start(&mgr);
        deliver_resume_notes(mgr.clone(), notes, Duration::from_millis(50))
            .unwrap()
            .join()
            .unwrap();

        let mut got = 0;
        for info in mgr.list() {
            let text = mgr.screen_text_for_test(info.id);
            // 按路径的最后一段比，不按 "/a" 比：Windows 上分隔符是反斜杠。
            if Path::new(&info.dir).ends_with("a") {
                assert!(text.contains("dct 重启完了"), "{text:?}");
                got += 1;
            } else {
                assert!(!text.contains("dct 重启完了"), "{text:?}");
            }
        }
        assert_eq!(got, 1);
        assert!(mgr.resume_skips().is_empty(), "{:?}", mgr.resume_skips());
    }

    /// 接回失败、被换成新开的会话时，那句「继续」不能落到新对话上，
    /// 也不该再报一条「没叫上」——换新会话的警告已经由看守线程报过了。
    #[test]
    fn continue_note_is_not_delivered_to_a_replacement_session() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![gone_idle_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&proj, "gone-idle");
        r.conversation_id = Some("old".into());
        r.interrupted = true;

        let mgr = Arc::new(SessionManager::new());
        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let (skips, by_id, notes) = restore_sessions(&[r], &all, &secrets, &mgr);
        assert_eq!(notes.len(), 1);
        mgr.set_resume_skips(skips);
        let _tick = Ticker::start(&mgr);
        let deliver = deliver_resume_notes(mgr.clone(), notes, Duration::from_millis(50)).unwrap();
        watch_resumed_by_id(mgr.clone(), all, by_id, Duration::from_secs(5))
            .unwrap()
            .join()
            .unwrap();
        deliver.join().unwrap();

        // 新开的会话显示 IDLE 之后再多等几拍，确认什么都没打进去。
        let list = mgr.list();
        assert_eq!(list.len(), 1);
        std::thread::sleep(Duration::from_millis(500));
        let text = mgr.screen_text_for_test(list[0].id);
        assert!(text.contains("IDLE"), "{text:?}");
        assert!(!text.contains("dct 重启完了"), "{text:?}");
        let warnings = mgr.resume_skips();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(matches!(
            warnings[0],
            crate::proto::WarningCode::SessionResumeSkipped { .. }
        ));
    }

    /// 分不出忙闲的会话（profile 没有忙/闲标记，状态一直是 Unknown）：屏幕
    /// 安静下来、键盘交给它之后照样收到「继续」，不会被当成「一直没空闲」丢掉。
    #[test]
    fn an_unknown_state_session_gets_its_note_once_its_screen_settles() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let quiet = Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "quiet"
            command = ["/bin/sh", "-c", 'stty -icanon; echo READY; cat', "sh"]
            is_agent = false
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap();
        let all = vec![quiet];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&proj, "quiet");
        r.conversation_id = Some("a".into());
        r.interrupted = true;
        let mgr = Arc::new(SessionManager::new());
        mgr.set_type_waits_for_test(
            Duration::ZERO,
            Duration::ZERO,
            Duration::from_millis(300),
        );
        let (_, _, notes) = restore_sessions(&[r], &all, &secrets, &mgr);
        let _tick = Ticker::start(&mgr);
        deliver_resume_notes(mgr.clone(), notes, Duration::from_millis(50))
            .unwrap()
            .join()
            .unwrap();
        let id = mgr.list()[0].id;
        assert_eq!(mgr.list()[0].state, crate::session::SessionState::Unknown);
        let text = mgr.screen_text_for_test(id);
        assert!(text.contains("dct 重启完了"), "{text:?}");
        assert!(mgr.resume_skips().is_empty(), "{:?}", mgr.resume_skips());
    }

    /// I7：新后台先开始应答，再在后台线程里一个个接回会话。接回 12 个要拍
    /// 12 张快照，同步接回的话这段时间谁连上来都没人答。
    #[test]
    fn the_daemon_answers_while_it_is_still_restoring_sessions() {
        let home = tempfile::tempdir().unwrap();
        let sock = home.path().join("d.sock");
        let profiles = crate::profile::profiles_dir_for_socket(&sock);
        std::fs::create_dir_all(&profiles).unwrap();
        std::fs::write(
            profiles.join("slowrest.toml"),
            crate::sys::testing::toml_with_sh(
                r#"
                name = "slowrest"
                command = ["/bin/sh", "-c", "sleep 3", "sh"]
                is_agent = true
                "#,
            ),
        )
        .unwrap();
        let proj = home.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        init_repo(&proj);
        let records: Vec<_> = (1..=12)
            .map(|i| {
                let mut r = rec(&proj, "slowrest");
                r.id = Some(i * 2);
                r
            })
            .collect();
        crate::last_sessions::save(
            &crate::last_sessions::last_sessions_path_for_socket(&sock),
            &records,
        )
        .unwrap();

        let mgr = Arc::new(SessionManager::new());
        let (s, m) = (sock.clone(), mgr.clone());
        std::thread::spawn(move || {
            let _ = run_with_manager(&s, m);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let answered = loop {
            if let Some(v) = crate::client::Client::connect(&sock)
                .ok()
                .and_then(|mut c| c.protocol())
            {
                break v;
            }
            assert!(Instant::now() < deadline, "后台一直没应答");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(answered, crate::proto::PROTOCOL_VERSION);
        assert!(
            mgr.is_restoring() && mgr.list().len() < 12,
            "应答的时候会话还该在接回中（已接回 {}）",
            mgr.list().len()
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        while mgr.is_restoring() {
            assert!(Instant::now() < deadline, "接回一直没完");
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut ids: Vec<u32> = mgr.list().iter().map(|s| s.id).collect();
        ids.sort();
        assert_eq!(ids, (1..=12).map(|i| i * 2).collect::<Vec<u32>>(), "编号照旧");
    }

    /// I6：Linux 上二进制被就地换掉之后，自己的路径读出来带着「 (deleted)」。
    /// 同一个路径上现在是新版本，正是要起的那个。
    #[test]
    fn a_deleted_exe_path_points_at_the_replacement() {
        assert_eq!(
            strip_deleted(PathBuf::from("/home/u/.local/bin/dct (deleted)")),
            PathBuf::from("/home/u/.local/bin/dct")
        );
        assert_eq!(
            strip_deleted(PathBuf::from("/home/u/.local/bin/dct")),
            PathBuf::from("/home/u/.local/bin/dct")
        );
    }

    /// M7：交接文件留 30 天，更老的启动时删掉；新的不动。
    #[test]
    fn old_handoffs_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("1-old.md");
        let new = dir.path().join("2-new.md");
        std::fs::write(&old, "x").unwrap();
        std::fs::write(&new, "x").unwrap();
        let now = std::time::SystemTime::now();
        let f = std::fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(now - Duration::from_secs(31 * 24 * 3600)).unwrap();
        drop(f);
        prune_old_handoffs(dir.path(), HANDOFF_KEEP, now);
        assert!(!old.exists(), "31 天前的该删掉");
        assert!(new.exists(), "新的不能动");
        // 目录不在也不出事。
        prune_old_handoffs(&dir.path().join("没有"), HANDOFF_KEEP, now);
    }

    /// I8：记下来的留言，重启后排在「继续」后面一条条送。
    #[test]
    fn held_messages_are_queued_after_the_continue_note() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![idle_echo_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&proj, "idle-echo");
        r.conversation_id = Some("a".into());
        r.interrupted = true;
        r.held_messages = vec!["MSG-ONE".into(), "MSG-TWO".into()];
        let mgr = Arc::new(SessionManager::new());
        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let (_, _, notes) = restore_sessions(&[r], &all, &secrets, &mgr);
        let kinds: Vec<_> = notes.iter().map(|n| (n.kind, n.text.clone())).collect();
        assert_eq!(kinds.len(), 3, "{kinds:?}");
        assert_eq!(kinds[0].0, crate::resume_notes::NoteKind::Note);
        assert_eq!(
            kinds[1],
            (crate::resume_notes::NoteKind::Message, "MSG-ONE".to_string())
        );
        assert_eq!(
            kinds[2],
            (crate::resume_notes::NoteKind::Message, "MSG-TWO".to_string())
        );
        let _tick = Ticker::start(&mgr);
        deliver_resume_notes(mgr.clone(), notes, Duration::from_millis(50))
            .unwrap()
            .join()
            .unwrap();
        let text = mgr.screen_text_for_test(mgr.list()[0].id);
        assert!(text.contains("MSG-ONE") && text.contains("MSG-TWO"), "{text:?}");
    }

    /// 一直没空闲的会话：到期后变成一条界面警告。
    #[test]
    fn an_undeliverable_note_becomes_a_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![echo_id_probe()]; // 没有 idle_pattern，永远不会 Idle
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&proj, "echo-id");
        r.conversation_id = Some("a".into());
        r.interrupted = true;
        let mgr = Arc::new(SessionManager::new());
        let (_, _, mut notes) = restore_sessions(&[r], &all, &secrets, &mgr);
        notes[0].deadline = std::time::Instant::now() + Duration::from_millis(200);
        let _tick = Ticker::start(&mgr);
        deliver_resume_notes(mgr.clone(), notes, Duration::from_millis(50))
            .unwrap()
            .join()
            .unwrap();
        let warnings = mgr.resume_skips();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(matches!(
            &warnings[0],
            crate::proto::WarningCode::ResumeNoteDropped { dir } if dir.ends_with("proj")
        ));
    }

    /// 接不回、开在那儿显示 IDLE 的探针：没有任何接回参数。
    fn plain_idle_probe() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "plain-idle"
            command = ["/bin/sh", "-c", 'stty -icanon; printf "IDLE\n"; cat', "sh"]
            is_agent = false
            idle_pattern = "IDLE"
            "#,
        ))
        .unwrap()
    }

    /// 「先读交接」等交接文件出现了再打：重启时 agent 还没写完（codex 的
    /// TUI 被关了，背后的 app-server 还在写），过一会儿文件才出现，照样送到。
    #[test]
    fn a_read_handoff_note_waits_for_a_file_written_after_the_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![plain_idle_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let h = tmp.path().join("1-late.md");
        let mut r = rec(&proj, "plain-idle");
        r.handoff = Some(h.clone());
        let mgr = Arc::new(SessionManager::new());
        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let (skips, _, notes) = restore_sessions(&[r], &all, &secrets, &mgr);
        assert!(skips.is_empty(), "{skips:?}");
        assert_eq!(notes.len(), 1, "文件还没有也要排上");
        let _tick = Ticker::start(&mgr);
        let deliver = deliver_resume_notes(mgr.clone(), notes, Duration::from_millis(50)).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let id = mgr.list()[0].id;
        assert!(
            !mgr.screen_text_for_test(id).contains("dct 刚重启"),
            "文件没出现就不该打"
        );
        std::fs::write(&h, "x").unwrap();
        deliver.join().unwrap();
        let text = mgr.screen_text_for_test(id);
        assert!(text.contains("dct 刚重启"), "{text:?}");
        assert!(mgr.resume_skips().is_empty(), "{:?}", mgr.resume_skips());
    }

    /// 交接文件到期限都没出现：提示用户「它没写成交接」，不是「它没准备好」。
    #[test]
    fn a_handoff_that_never_appears_becomes_a_handoff_missing_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![plain_idle_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&proj, "plain-idle");
        r.handoff = Some(tmp.path().join("never.md"));
        let mgr = Arc::new(SessionManager::new());
        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let (_, _, mut notes) = restore_sessions(&[r], &all, &secrets, &mgr);
        notes[0].deadline = std::time::Instant::now() + Duration::from_millis(300);
        let _tick = Ticker::start(&mgr);
        deliver_resume_notes(mgr.clone(), notes, Duration::from_millis(50))
            .unwrap()
            .join()
            .unwrap();
        let warnings = mgr.resume_skips();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(matches!(
            &warnings[0],
            crate::proto::WarningCode::HandoffMissing { dir } if dir.ends_with("proj")
        ));
    }

    /// N3：被打断、接不回、又没留交接的会话（比如一直不能接按键、被放弃了
    /// 的那个），重启后什么都收不到：当场提示用户。
    #[test]
    fn an_interrupted_unresumable_session_without_a_handoff_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![plain_idle_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&proj, "plain-idle");
        r.interrupted = true;
        let mgr = Arc::new(SessionManager::new());
        let (skips, _, notes) = restore_sessions(&[r.clone()], &all, &secrets, &mgr);
        assert!(notes.is_empty());
        assert!(
            matches!(&skips[..], [crate::proto::WarningCode::HandoffMissing { dir }] if dir.ends_with("proj")),
            "{skips:?}"
        );
        // 没被打断的不提示
        r.interrupted = false;
        let mgr = Arc::new(SessionManager::new());
        let (skips, _, _) = restore_sessions(&[r], &all, &secrets, &mgr);
        assert!(skips.is_empty(), "{skips:?}");
    }

    /// N6：会话没接回来（目录没了），替它存着的留言送不到了，每条都要提示。
    #[test]
    fn held_messages_of_a_skipped_session_are_reported_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        let all = vec![idle_echo_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&tmp.path().join("gone"), "idle-echo");
        r.held_messages = vec!["A".into(), "B".into()];
        let mgr = Arc::new(SessionManager::new());
        let (skips, _, notes) = restore_sessions(&[r], &all, &secrets, &mgr);
        assert!(notes.is_empty());
        let held = skips
            .iter()
            .filter(|w| matches!(w, crate::proto::WarningCode::HeldMessageDropped { .. }))
            .count();
        assert_eq!(held, 2, "{skips:?}");
    }

    /// N5：取消重启后「dct 不重启了」没送进去，提示里不能说「重启后」。
    #[test]
    fn a_dropped_cancel_note_has_its_own_warning() {
        use crate::proto::WarningCode;
        use crate::resume_notes::{Note, NoteKind};
        let n = |kind, needs_file: Option<PathBuf>| Note {
            id: 1,
            text: String::new(),
            deadline: std::time::Instant::now(),
            dir: "/p".into(),
            kind,
            needs_file,
        };
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        assert!(matches!(
            dropped_warning(n(NoteKind::Cancel, None), &yes),
            WarningCode::CancelNoteDropped { .. }
        ));
        assert!(matches!(
            dropped_warning(n(NoteKind::Note, None), &no),
            WarningCode::ResumeNoteDropped { .. }
        ));
        assert!(matches!(
            dropped_warning(n(NoteKind::Note, Some("/h.md".into())), &yes),
            WarningCode::ResumeNoteDropped { .. }
        ));
        assert!(matches!(
            dropped_warning(n(NoteKind::Note, Some("/h.md".into())), &no),
            WarningCode::HandoffMissing { .. }
        ));
        assert!(matches!(
            dropped_warning(n(NoteKind::Message, None), &yes),
            WarningCode::HeldMessageDropped { .. }
        ));
        for l in crate::i18n::Lang::all() {
            let s =
                crate::i18n::msg::warning(*l, &WarningCode::CancelNoteDropped { dir: "/p".into() });
            assert!(
                !s.contains("重启后") && !s.contains("after the restart"),
                "{s}"
            );
        }
    }

    /// 恢复完以后落盘的清单里不再带 `interrupted` / `handoff`，下次重启
    /// 不会再叫一遍。
    #[test]
    fn restore_clears_interrupted_and_handoff_flags_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![idle_echo_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&proj, "idle-echo");
        r.conversation_id = Some("a".into());
        r.interrupted = true;
        r.handoff = Some(tmp.path().join("h.md"));
        let path = tmp.path().join("last.toml");
        let mgr = SessionManager::new();
        mgr.set_last_sessions_path(path.clone());
        let _ = restore_sessions(&[r], &all, &secrets, &mgr);
        let recs = crate::last_sessions::load(&path);
        assert_eq!(recs.len(), 1);
        assert!(!recs[0].interrupted);
        assert_eq!(recs[0].handoff, None);
    }

    /// 接回失败（agent 一起来就退出）：死格子拿掉，原处新开一个（新 id、
    /// 原来的名字），并且有一条「没能接回原来的对话」的警告递到界面上。
    #[test]
    fn a_session_whose_conversation_is_gone_is_restarted_fresh_and_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![gone_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let mut r = rec(&proj, "gone-probe");
        r.conversation_id = Some("old".into());
        r.tag = "修登录白屏".into();

        let mgr = Arc::new(SessionManager::new());
        let (skips, by_id, _) = restore_sessions(&[r], &all, &secrets, &mgr);
        assert!(skips.is_empty(), "{skips:?}");
        assert_eq!(by_id.len(), 1);
        mgr.set_resume_skips(skips);
        watch_resumed_by_id(mgr.clone(), all, by_id, Duration::from_secs(5))
            .expect("该起看守线程")
            .join()
            .unwrap();

        let list = mgr.list();
        assert_eq!(list.len(), 1, "死格子要拿掉，只剩新开的那个：{list:?}");
        assert_eq!(list[0].tag, "修登录白屏", "名字要留着");
        let id = list[0].id;
        let conv = mgr.conversation_of(id).expect("新开的要有新 id");
        assert_ne!(conv, "old");
        let texts = wait_for_args(&mgr, &[id]);
        assert!(
            texts[0].contains(&format!("ARGS --session-id {conv}")),
            "{texts:?}"
        );

        let warnings = mgr.resume_skips();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        match &warnings[0] {
            crate::proto::WarningCode::SessionResumeSkipped {
                reason, profile, ..
            } => {
                assert_eq!(
                    *reason,
                    crate::proto::SessionResumeSkipReason::ConversationGone
                );
                assert_eq!(profile, "gone-probe");
            }
            other => panic!("应当是 SessionResumeSkipped：{other:?}"),
        }
    }

    /// 接回成功、一直活着的会话：盯满时间也不动它，不报警告。
    #[test]
    fn a_session_resumed_by_id_that_stays_up_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![echo_id_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let mut r = rec(&proj, "echo-id");
        r.conversation_id = Some("keep".into());

        let mgr = Arc::new(SessionManager::new());
        let (skips, by_id, _) = restore_sessions(&[r], &all, &secrets, &mgr);
        assert!(skips.is_empty());
        let before: Vec<u32> = mgr.list().iter().map(|s| s.id).collect();
        watch_resumed_by_id(mgr.clone(), all, by_id, Duration::from_millis(500))
            .unwrap()
            .join()
            .unwrap();

        let after: Vec<u32> = mgr.list().iter().map(|s| s.id).collect();
        assert_eq!(before, after);
        assert_eq!(mgr.conversation_of(after[0]).as_deref(), Some("keep"));
        assert!(mgr.resume_skips().is_empty());
    }

    /// 「正在盯接回」这面旗：盯的线程一结束就放下，没东西可盯也马上放下——
    /// 常驻会话的看守看这面旗停手，旗要是忘了放，常驻会话就再也不会被重开。
    #[test]
    fn the_resume_watch_flag_is_lowered_when_the_watch_ends() {
        let mgr = Arc::new(SessionManager::new());
        mgr.set_resume_watching(true);
        assert!(watch_resumed_by_id(mgr.clone(), vec![], vec![], Duration::from_secs(5)).is_none());
        assert!(!mgr.is_resume_watching(), "没东西可盯，旗要马上放下");

        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![echo_id_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));
        let mut r = rec(&proj, "echo-id");
        r.conversation_id = Some("keep".into());
        let (_, by_id, _) = restore_sessions(&[r], &all, &secrets, &mgr);
        mgr.set_resume_watching(true);
        let h = watch_resumed_by_id(mgr.clone(), all, by_id, Duration::from_millis(500)).unwrap();
        assert!(mgr.is_resume_watching(), "盯着的时候旗要立着");
        h.join().unwrap();
        assert!(!mgr.is_resume_watching(), "盯完了旗要放下");
        for s in mgr.list() {
            mgr.discard(s.id);
        }
    }

    /// 刚接回就被用户停掉：那是用户的意思，不是接回失败，不能再开一个。
    #[test]
    fn a_resumed_session_stopped_on_purpose_is_not_restarted() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![echo_id_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let mut r = rec(&proj, "echo-id");
        r.conversation_id = Some("keep".into());

        let mgr = Arc::new(SessionManager::new());
        let (_, by_id, _) = restore_sessions(&[r], &all, &secrets, &mgr);
        let id = by_id[0].id;
        mgr.stop(id).unwrap();
        watch_resumed_by_id(mgr.clone(), all, by_id, Duration::from_millis(500))
            .unwrap()
            .join()
            .unwrap();

        // 停掉的当场离开名册，看守线程也不能当成接回失败再开一个。
        let ids: Vec<u32> = mgr.list().iter().map(|s| s.id).collect();
        assert!(ids.is_empty(), "不该多出一个新开的：{ids:?}");
        assert_eq!(
            mgr.liveness(id),
            crate::session::Liveness::Ended(crate::proto::EndedHow::StoppedByUser)
        );
        assert!(mgr.resume_skips().is_empty());
    }

    /// 接回之后被用户强行停掉（kill）：同上，不重开、不报警告。
    #[test]
    fn a_resumed_session_killed_on_purpose_is_not_restarted() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir(&proj).unwrap();
        let all = vec![echo_id_probe()];
        let secrets = SecretStore::load(&tmp.path().join("secrets.toml"));

        let mut r = rec(&proj, "echo-id");
        r.conversation_id = Some("keep".into());

        let mgr = Arc::new(SessionManager::new());
        let (_, by_id, _) = restore_sessions(&[r], &all, &secrets, &mgr);
        mgr.kill(by_id[0].id).unwrap();
        let _tick = Ticker::start(&mgr);
        watch_resumed_by_id(mgr.clone(), all, by_id, Duration::from_millis(500))
            .unwrap()
            .join()
            .unwrap();

        assert!(mgr.list().is_empty(), "{:?}", mgr.list());
        assert!(mgr.resume_skips().is_empty());
    }

    // 用 cat 冒充 agent：能收输入、不会自己退出，is_agent = true 才会触发
    // create() 里的 git checkpoint。
    fn fake_agent() -> Profile {
        Profile {
            ready_pattern: None,
            login_check: vec![],
            name: "daemon-lock-fake".into(),
            command: vec![crate::sys::testing::tool("cat")],
            is_agent: true,
            idle_pattern: None,
            busy_pattern: None,
            error_pattern: None,
            ask_pattern: None,
            activity_noise: Vec::new(),
            env: Default::default(),
            secret: None,
            install: None,
            login: None,
            headless: None,
            api: None,
            label: Default::default(),
            note: Default::default(),
            resume_args: Default::default(),
            session_id_args: Default::default(),
            resume_id_args: Default::default(),
            conversation_file: Default::default(),
            conversation_file_key: Default::default(),
            note_args: Default::default(),
            quota: None,
            pairable: false,
            backend_only: false,
        }
    }

    /// 回归测试，对应审查发现「原始 OS 报错会红字出现在选择器标题上」：
    /// `Request::Profiles` 拼 warning 时不能只把 `SecretStore::load_error()`
    /// 的文案接上就完事——那句话本身已经是人话了（见 secrets.rs），但这里
    /// 还要点名是哪个文件，且组装出来的整句不能再夹带任何英文系统原话。
    #[test]
    fn profiles_warning_names_the_broken_secrets_file_in_chinese() {
        let secrets_dir = tempfile::tempdir().unwrap();
        let secrets_path = secrets_dir.path().join("secrets.toml");
        std::fs::write(&secrets_path, "这不是 TOML {{{").unwrap();

        let mgr = Arc::new(SessionManager::new());
        let secrets = Arc::new(Mutex::new(SecretStore::load(&secrets_path)));
        let store_dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(Store::load(
            &store_dir.path().join("projects.json"),
        )));
        let profiles_dir = tempfile::tempdir().unwrap();

        let resp = handle(
            Request::Profiles {
                lang: crate::i18n::Lang::Zh,
            },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        );

        match resp {
            Response::Profiles { warnings, .. } => {
                // 守护进程报的是**码**。它点名了是哪个文件，但一个字的
                // 文案都不组——句子由界面用 `i18n::msg::warning` 组出来。
                let w = warnings
                    .iter()
                    .find(|w| matches!(w, crate::proto::WarningCode::SecretsCorrupt { .. }))
                    .expect("密钥文件读坏了必须有 warning");
                let crate::proto::WarningCode::SecretsCorrupt { path } = w else {
                    unreachable!()
                };
                assert_eq!(
                    path,
                    &secrets_path.display().to_string(),
                    "要点名是哪个文件"
                );

                // 组出来的那句话仍然要满足原来的两条约束：一行、不带
                // toml 库自带的图形化 Display。
                let line = crate::i18n::msg::warning(crate::i18n::Lang::Zh, w);
                assert!(!line.contains('\n'), "不能是多行栈追踪：{line}");
                assert!(
                    !line.contains("TOML parse error"),
                    "toml 库自带的图形化 Display 不能漏出来：{line}"
                );
            }
            other => panic!("期待 Response::Profiles，得到 {other:?}"),
        }
    }

    /// 守护进程不该替用户决定语言。它是常驻的、可能同时服务多个界面的进程，
    /// 「谁的语言是什么」不是它的状态——界面在请求里带上，它照着取就行。
    /// 以前这里硬编码 `Lang::Zh`，于是 profile 的 `en` 文案写了也永远没人读。
    #[test]
    fn profiles_are_labelled_in_the_language_the_client_asked_for() {
        let mgr = Arc::new(SessionManager::new());
        let secrets_dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &secrets_dir.path().join("secrets.toml"),
        )));
        let store_dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(Store::load(
            &store_dir.path().join("projects.json"),
        )));
        let profiles_dir = tempfile::tempdir().unwrap();

        let labels = |lang| match handle(
            Request::Profiles { lang },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        ) {
            Response::Profiles { entries, .. } => entries
                .into_iter()
                .map(|e| format!("{}|{}", e.label, e.note))
                .collect::<Vec<_>>()
                .join("  "),
            other => panic!("期待 Response::Profiles，得到 {other:?}"),
        };

        let zh = labels(crate::i18n::Lang::Zh);
        let en = labels(crate::i18n::Lang::En);
        assert!(
            zh.contains("命令行"),
            "中文下 shell 的名字是「命令行」：{zh}"
        );
        assert_ne!(zh, en, "换了语言，菜单文案必须真的跟着变");
    }

    /// **建会话必须快，而且不许攥着密钥仓的锁。** 两件事一条测试。
    ///
    /// 「快」是 2026-09-26 那次事故的成文版：第一次 git checkpoint 原来是
    /// 同步拍的，耗时跟工作树大小走——22GB 的项目实测 43.77 秒，而界面那条
    /// 连接只等 5 秒（`client::READ_TIMEOUT`）。于是守护进程把会话建出来了，
    /// 界面却超时、停在选择器上报一句「建不起来」；用户看到「选了没反应」，
    /// 再选一次，同一个项目里攒出一串重复会话（实测一次攒了六个）。快照
    /// 已经挪进后台线程（见
    /// `session::tests::creating_a_session_is_not_held_up_by_the_first_checkpoint`），
    /// 这里用一个**故意造大的仓库**钉住它不许挪回来。
    ///
    /// 「不许持锁」是更早一次审查的回归：`handle()` 曾经在建会话的整段流程里
    /// 一直攥着 secrets 锁，而 `SetSecret`/`DeleteSecret` 这两个本该极快的
    /// 操作绝不能被堵住排队。慢活挪走之后这条已经不容易踩中，但断言留着——
    /// 哪天又有人往 `Create` 里塞同步慢活，上面那条先红，这条随后。
    ///
    /// 直接调用 `handle()` 而不是走真实 socket，是为了最直接地量最本质的
    /// 东西，不掺网络往返的噪音。
    #[test]
    fn create_does_not_hold_the_secrets_lock_across_the_slow_work() {
        let repo = tempfile::tempdir().unwrap();
        init_big_repo(repo.path(), 20);

        let mgr = Arc::new(SessionManager::new());
        mgr.register_profile(fake_agent());

        let secrets_dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &secrets_dir.path().join("secrets.toml"),
        )));
        let store_dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Mutex::new(Store::load(
            &store_dir.path().join("projects.json"),
        )));
        // 空目录：这条测试不关心磁盘 profile，`daemon-lock-fake` 只在
        // `mgr` 的 `extra_profiles` 里注册过。
        let profiles_dir = tempfile::tempdir().unwrap();

        let mgr2 = mgr.clone();
        let store2 = store.clone();
        let secrets2 = secrets.clone();
        let repo_path = repo.path().display().to_string();
        let profiles_dir_path = profiles_dir.path().to_path_buf();
        let create_handle = std::thread::spawn(move || {
            let t = Instant::now();
            let resp = handle(
                Request::Create {
                    dir: repo_path,
                    profile: "daemon-lock-fake".into(),
                    remember: true,
                },
                &mgr2,
                &store2,
                &secrets2,
                &profiles_dir_path,
                &test_phone(),
                &test_bridge(),
                &test_event_tx(),
                None,
                &test_pairs(),
                &test_live(),
                Origin::Local,
            );
            (t.elapsed(), resp)
        });

        // 让 Create 那个线程先跑起来，再去抢锁。
        std::thread::sleep(Duration::from_millis(5));

        let t = Instant::now();
        drop(recover(secrets.lock()));
        let lock_wait = t.elapsed();

        let (create_elapsed, create_resp) = create_handle.join().unwrap();

        assert!(
            matches!(create_resp, Response::Created { .. }),
            "Create 应该最终成功，实际 {create_resp:?}"
        );
        // 第一次快照挪进了后台线程之后，Create 本身就不许慢（同
        // tests/concurrency.rs `list_is_not_blocked_by_slow_create`）：慢了界面
        // 5 秒超时、用户再点一次，攒出重复会话。锁当然更不会被攥过慢活。
        assert!(
            create_elapsed < Duration::from_millis(300),
            "Create 又开始等慢活了：{create_elapsed:?}"
        );
        assert!(
            lock_wait < Duration::from_millis(100),
            "secrets 锁被慢 Create 攥着不放：等了 {lock_wait:?}（同期 Create 耗时 {create_elapsed:?}）"
        );
    }

    // 冒充一个会报错的 agent：echo BOOM 之后常驻，好让 tick() 判成 Failed
    // 而不是 Stopped（同 session.rs::tests::failing_agent）。
    fn failing_agent() -> Profile {
        Profile {
            ready_pattern: None,
            login_check: vec![],
            name: "daemon-explain-fake".into(),
            command: crate::sys::testing::sh_c("echo BOOM; sleep 5"),
            is_agent: true,
            idle_pattern: None,
            busy_pattern: None,
            error_pattern: Some("BOOM".into()),
            ask_pattern: None,
            activity_noise: Vec::new(),
            env: Default::default(),
            secret: None,
            install: None,
            login: None,
            headless: None,
            api: None,
            label: Default::default(),
            note: Default::default(),
            resume_args: Default::default(),
            session_id_args: Default::default(),
            resume_id_args: Default::default(),
            conversation_file: Default::default(),
            conversation_file_key: Default::default(),
            note_args: Default::default(),
            quota: None,
            pairable: false,
            backend_only: false,
        }
    }

    struct FixedAnswer;
    impl crate::llm::Backend for FixedAnswer {
        fn complete(&self, _p: &crate::llm::Prompt) -> Result<String, crate::llm::LlmError> {
            Ok("这个命令没配好，重开一次就行。".into())
        }
    }

    /// 回归测试：`Request::Explanation` 真的接到了 `mgr.explanation()`，不是
    /// 一条只在类型上存在、`handle()` 里没人接的死请求。
    #[test]
    fn explanation_request_is_wired_to_the_session_manager() {
        let repo = tempfile::tempdir().unwrap();
        {
            let run = |args: &[&str]| {
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(repo.path())
                    .output()
                    .unwrap();
            };
            run(&["init", "-q"]);
            run(&["config", "user.email", "t@example.com"]);
            run(&["config", "user.name", "t"]);
            std::fs::write(repo.path().join("a.txt"), "hi\n").unwrap();
            run(&["add", "-A"]);
            run(&["commit", "-q", "-m", "init"]);
        }

        let mgr = Arc::new(SessionManager::new());
        mgr.register_profile(failing_agent());
        mgr.set_backend(Some(Arc::new(FixedAnswer)));
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &tempfile::tempdir().unwrap().path().join("secrets.toml"),
        )));
        let store = Arc::new(Mutex::new(Store::load(
            &tempfile::tempdir().unwrap().path().join("projects.json"),
        )));
        let profiles_dir = tempfile::tempdir().unwrap();

        let id = mgr
            .create(repo.path(), "daemon-explain-fake", None, &[])
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            mgr.tick();
            let resp = handle(
                Request::Explanation { id },
                &mgr,
                &store,
                &secrets,
                profiles_dir.path(),
                &test_phone(),
                &test_bridge(),
                &test_event_tx(),
                None,
                &test_pairs(),
                &test_live(),
                Origin::Local,
            );
            if let Response::Explanation(Some(text)) = resp {
                assert_eq!(text, "这个命令没配好，重开一次就行。");
                return;
            }
            assert!(Instant::now() < deadline, "Explanation 请求一直没接到解释");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// 没有对应会话时，`Explanation` 也要老老实实回 `None`，不能 panic
    /// 或者报错——「问不到」跟「没配后端」在界面眼里是同一件事。
    #[test]
    fn explanation_for_an_unknown_session_is_none_not_an_error() {
        let mgr = Arc::new(SessionManager::new());
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &tempfile::tempdir().unwrap().path().join("secrets.toml"),
        )));
        let store = Arc::new(Mutex::new(Store::load(
            &tempfile::tempdir().unwrap().path().join("projects.json"),
        )));
        let profiles_dir = tempfile::tempdir().unwrap();

        let resp = handle(
            Request::Explanation { id: 9999 },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        );
        assert!(matches!(resp, Response::Explanation(None)));
    }

    /// **Critical 回归测试.** 没写 `[llm]`（这里就是没有 `config.toml` 这个
    /// 文件——「不存在」和「写了但没这一段」在 `config.rs` 里是同一件事）
    /// 是绝大多数用户的正常状态，出错解释必须整个关着：`install_llm_backend`
    /// 压根不能调 `resolve()`，更不能装上一个会把终端内容发出去的后端。
    ///
    /// 断言的是 `backend_is_set()` 这个布尔值，不是「问一次真实网络/CLI
    /// 会不会成功」——就算 provider 显式写成 `claude` + `Transport::Cli`，如果
    /// Critical 那个 bug 还在，这条路径的 `resolve()` 本来就会成功（`Cli`
    /// 传输不需要凭据），间接测法（等一个 explanation 出现）反而会被「这台
    /// 机器上到底装没装 claude CLI」这种环境噪音污染，钉不住真正的问题。
    #[test]
    fn no_llm_section_means_no_backend_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock"); // 旁边故意不写 config.toml
        let mgr = SessionManager::new();

        install_llm_backend(&socket, &dir.path().join("profiles"), &mgr);

        assert!(
            !mgr.backend_is_set(),
            "没写 [llm] 就不该装后端——这是隐私边界，不是默认值的事"
        );
    }

    /// 反过来钉住「写了就真的开」：不能为了堵上面那条回归，把功能焊死关掉。
    /// 显式写了 provider（这里借一个内置 profile 的名字，`Transport::Cli` 只是
    /// 记下命令，不在这一步真的起子进程）就该接上。
    #[test]
    fn an_llm_section_with_a_provider_does_install_a_backend() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        std::fs::write(
            crate::config::config_path_for_socket(&socket),
            "[llm]\nprovider = \"claude\"\ntransport = \"cli\"\n",
        )
        .unwrap();
        let mgr = SessionManager::new();

        install_llm_backend(&socket, &dir.path().join("profiles"), &mgr);

        assert!(
            mgr.backend_is_set(),
            "写了 provider 就该是一次显式的开——这条不能被上一条回归测试误伤"
        );
        assert!(mgr.llm_problem().is_none(), "接上了就不该留着一条抱怨");
    }

    /// `[llm]` 没写 provider = 没配：不装后端，原因记成 `NoProvider`，
    /// 这样界面警告栏会带着那一句「请写 provider = ...」去找用户。
    #[test]
    fn a_bare_llm_section_installs_nothing_and_leaves_the_hint() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        std::fs::write(crate::config::config_path_for_socket(&socket), "[llm]\n").unwrap();
        let mgr = SessionManager::new();

        install_llm_backend(&socket, &dir.path().join("profiles"), &mgr);

        assert!(!mgr.backend_is_set(), "没写 provider 不该装任何后端");
        assert_eq!(
            mgr.llm_problem(),
            Some(crate::llm::resolve::ResolveError::NoProvider)
        );
    }

    /// 用户开了出错解释、却配错了，**这件事必须走得到他眼前**。
    ///
    /// 守护进程那句 `eprintln!` 是看不见的：界面进程拉起它的时候把 stderr
    /// 接到了 `/dev/null`（`client::spawn_daemon`，不然每一行都会糊在 TUI
    /// 上）。所以原因要记在守护进程上，并且跟着 `Request::Profiles` 一起
    /// 顶到界面的警告栏——这条测试钉的就是这条通路，从「配错了」一直到
    /// 「界面拿到一条能读的警告」。
    #[test]
    fn a_broken_llm_setting_reaches_the_user_instead_of_going_silent() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        std::fs::write(
            crate::config::config_path_for_socket(&socket),
            "[llm]\nprovider = \"根本没有这个\"\n",
        )
        .unwrap();
        let mgr = Arc::new(SessionManager::new());
        let profiles_dir = dir.path().join("profiles");

        install_llm_backend(&socket, &profiles_dir, &mgr);

        assert!(!mgr.backend_is_set(), "连不上就不该装后端");
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &dir.path().join("secrets.toml"),
        )));
        let store = Arc::new(Mutex::new(Store::load(&dir.path().join("projects.json"))));
        let resp = handle(
            Request::Profiles {
                lang: crate::i18n::Lang::Zh,
            },
            &mgr,
            &store,
            &secrets,
            &profiles_dir,
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        );
        let Response::Profiles { warnings, .. } = resp else {
            panic!("期待 Response::Profiles");
        };
        let w = warnings
            .iter()
            .find(|w| matches!(w, crate::proto::WarningCode::LlmUnavailable(_)))
            .expect("配错了却一个警告都没有——用户会以为功能坏了却查不到任何线索");
        let line = crate::i18n::msg::warning(crate::i18n::Lang::Zh, w);
        assert!(
            line.contains("根本没有这个"),
            "要点名是设置里的哪个名字写错了：{line}"
        );
    }

    /// **钉住 review 之后补上的路由**：`restore_last_sessions` 跳过的
    /// 那几条不能只活在 stderr 里（真正被 TUI 拉起来的守护进程 stdio
    /// 全接到 `/dev/null`，谁都看不见）——`mgr.set_resume_skips` 记下来，
    /// 必须真的经 `Request::Profiles` 走到界面能读到的地方，跟
    /// `LlmUnavailable` 走的是同一条路。
    #[test]
    fn skipped_session_resume_reaches_the_user_through_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let profiles_dir = dir.path().join("profiles");
        let mgr = Arc::new(SessionManager::new());
        mgr.set_resume_skips(vec![crate::proto::WarningCode::SessionResumeSkipped {
            dir: "/w/dc-terminal".to_string(),
            profile: "claude".to_string(),
            reason: crate::proto::SessionResumeSkipReason::DirGone,
        }]);

        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &dir.path().join("secrets.toml"),
        )));
        let store = Arc::new(Mutex::new(Store::load(&dir.path().join("projects.json"))));
        let resp = handle(
            Request::Profiles {
                lang: crate::i18n::Lang::Zh,
            },
            &mgr,
            &store,
            &secrets,
            &profiles_dir,
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        );
        let Response::Profiles { warnings, .. } = resp else {
            panic!("期待 Response::Profiles");
        };
        let w = warnings
            .iter()
            .find(|w| matches!(w, crate::proto::WarningCode::SessionResumeSkipped { .. }))
            .expect("跳过的会话恢复没有走到警告里——用户按了 y，一个格子却悄悄消失");
        let line = crate::i18n::msg::warning(crate::i18n::Lang::Zh, w);
        assert!(
            line.contains("/w/dc-terminal") && line.contains("claude"),
            "要点名是哪个目录、哪个 agent：{line}"
        );
    }

    /// `bare_handle_deps` 的返回值：调用 `handle()` 要用的三个壳
    /// （mgr/store/secrets）以及一个空 profiles 目录。
    type BareHandleDeps = (
        Arc<SessionManager>,
        Arc<Mutex<Store>>,
        Arc<Mutex<SecretStore>>,
        tempfile::TempDir,
    );

    /// 拼齐调用 `handle()` 要用的三个壳（mgr/store/secrets）以及一个空
    /// profiles 目录，手机通知的这几条测试都不关心这几个，只是签名要它们。
    fn bare_handle_deps() -> BareHandleDeps {
        let mgr = Arc::new(SessionManager::new());
        let store = Arc::new(Mutex::new(Store::load(
            &tempfile::tempdir().unwrap().path().join("projects.json"),
        )));
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &tempfile::tempdir().unwrap().path().join("secrets.toml"),
        )));
        let profiles_dir = tempfile::tempdir().unwrap();
        (mgr, store, secrets, profiles_dir)
    }

    /// 用 `bare_handle_deps` 那套壳，以指定来源跑一条请求；家目录指到临时目录，
    /// 开关文件落在 `<home>/mesh/`。
    fn handle_from(origin: Origin, home: &Path, req: Request) -> Response {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        mgr.set_pair_models_home(home.to_path_buf());
        handle(
            req,
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            origin,
        )
    }

    fn remote() -> Origin {
        Origin::Remote { from: "Mac".into() }
    }

    fn switch_on(home: &Path) -> bool {
        crate::mesh::store::Store::at(home.join("mesh")).remote_control()
    }

    /// 本机 socket 上的 `RemoteControl`：`serve` 分到 `handle_remote` →
    /// `remote_control`。`host` 没接上（没登录）时照样能看能改，在场名单是空的。
    fn local_remote_control(
        home: &Path,
        set: Option<bool>,
        host: Option<&crate::mesh::remote_host::RemoteHost>,
    ) -> Response {
        let (mgr, ..) = bare_handle_deps();
        mgr.set_pair_models_home(home.to_path_buf());
        remote_control(&mgr, set, host).unwrap()
    }

    #[test]
    fn local_origin_can_read_and_toggle_remote_control() {
        let home = tempfile::tempdir().unwrap();
        let resp = local_remote_control(home.path(), None, None);
        assert!(matches!(resp, Response::RemoteControl { on: false, .. }), "{resp:?}");
        let resp = local_remote_control(home.path(), Some(true), None);
        assert!(matches!(resp, Response::RemoteControl { on: true, .. }), "{resp:?}");
        assert!(switch_on(home.path()));
    }

    /// 在场名单从被操作的那一头（`RemoteHost`）来；关开关（`K`、设置页）
    /// 先把开关关上、再把人踢掉——名单随之清空。
    #[test]
    fn remote_control_lists_viewers_and_switching_off_kicks_them() {
        use crate::mesh::remote::CallBody;
        use crate::mesh::remote_host::{Call, RemoteHost};
        let home = tempfile::tempdir().unwrap();
        local_remote_control(home.path(), Some(true), None);

        let inbox = crate::mesh::deliver::testing::FakeInbox::new();
        let hub = crate::mesh::net::testing::FakeHub::new();
        // 答复封不出来（`None`）就不发：这里只看在场名单。
        let host = RemoteHost::new(inbox, Arc::new(hub.net_for("c-me")), Arc::new(|_, _| None));
        host.submit(Call {
            env_seq: 1,
            msg: dct_mesh::seal::Message {
                id: "m1".into(),
                kind: dct_mesh::seal::Kind::RemoteCall,
                from: "c-other".into(),
                from_session: String::new(),
                to: "c-me".into(),
                to_session: String::new(),
                body: String::new(),
                sent_at: 0,
            },
            from_name: "Mac".into(),
            me_name: "PC".into(),
            body: CallBody {
                seq: 1,
                req: Request::Screens { ids: vec![1] },
            },
        });

        let resp = local_remote_control(home.path(), None, Some(&host));
        let Response::RemoteControl { on, viewers } = resp else {
            panic!("{resp:?}")
        };
        assert!(on);
        assert_eq!(viewers, ["Mac"]);

        let resp = local_remote_control(home.path(), Some(false), Some(&host));
        let Response::RemoteControl { on, viewers } = resp else {
            panic!("{resp:?}")
        };
        assert!(!on && viewers.is_empty(), "{on} {viewers:?}");
        assert!(!switch_on(home.path()));
    }

    /// 不许经这台电脑转跳到第三台：远端电脑、手机页发来的 `RemoteCall` 一律拒，
    /// 连网络都不碰。
    #[test]
    fn remote_call_from_a_remote_origin_is_refused() {
        let home = tempfile::tempdir().unwrap();
        for origin in [remote(), Origin::Http] {
            let resp = handle_from(
                origin.clone(),
                home.path(),
                Request::RemoteCall {
                    peer: "C".into(),
                    req: Box::new(Request::List),
                },
            );
            assert!(
                matches!(resp, Response::Error(ErrorCode::RemoteForbidden)),
                "{origin:?}: {resp:?}"
            );
        }
    }

    #[test]
    fn remote_origin_cannot_toggle_remote_control() {
        let home = tempfile::tempdir().unwrap();
        let resp = handle_from(remote(), home.path(), Request::RemoteControl { set: Some(true) });
        assert!(matches!(resp, Response::Error(ErrorCode::RemoteForbidden)), "{resp:?}");
        assert!(!switch_on(home.path()));
    }

    #[test]
    fn http_origin_cannot_toggle_remote_control() {
        let home = tempfile::tempdir().unwrap();
        let resp = handle_from(
            Origin::Http,
            home.path(),
            Request::RemoteControl { set: Some(true) },
        );
        assert!(matches!(resp, Response::Error(ErrorCode::RemoteForbidden)), "{resp:?}");
        assert!(!switch_on(home.path()));
    }

    /// 第二道：就算路由层漏了，`Kill` 这种白名单外的请求进了 `handle` 也到不了执行。
    /// 额度这一版只给本机看：手机页和别的电脑都问不到。
    #[test]
    fn quota_is_answered_on_the_local_socket_only() {
        let home = tempfile::tempdir().unwrap();
        for origin in [remote(), Origin::Http] {
            let req = Request::Quota { lang: crate::i18n::Lang::Zh };
            let resp = handle_from(origin, home.path(), req);
            assert!(matches!(resp, Response::Error(ErrorCode::RemoteForbidden)), "{resp:?}");
        }
    }

    #[test]
    fn remote_origin_is_refused_off_whitelist_even_inside_handle() {
        let home = tempfile::tempdir().unwrap();
        let resp = handle_from(remote(), home.path(), Request::Kill { id: 1 });
        assert!(matches!(resp, Response::Error(ErrorCode::RemoteForbidden)), "{resp:?}");
    }

    /// 一个 `MeshInbox`：家目录在临时目录，mesh 目录里有这台电脑的钥匙、
    /// 一份「我 + 另一台 `c-other`（叫 Mac）」的名单，开关按 `on` 落盘。
    /// 项目列表里有 `/w/recent`（最近）和 `/w/pinned`（钉住）。
    fn mesh_inbox(home: &Path, on: bool) -> (MeshInbox, String, tempfile::TempDir) {
        use dct_mesh::roster::{self, Member};
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        mgr.set_pair_models_home(home.to_path_buf());
        {
            let mut st = recover(store.lock());
            st.touch(Path::new("/w/recent"));
            st.pin(Path::new("/w/pinned"));
        }
        let ms = crate::mesh::store::Store::at(home.join("mesh"));
        let keys = ms.load_or_create_keys(&crate::mesh::os_rand).unwrap();
        let me_ep = dct_mesh::id::endpoint_for(&keys.sign_pub());
        let me = Member {
            name: "B".into(),
            endpoint: me_ep.clone(),
            sign_pub: String::new(),
            kx_pub: String::new(),
            added_at: 1,
        };
        let mut r = roster::genesis(me.clone(), "g".into(), &keys).roster;
        r.members.push(Member {
            name: "Mac".into(),
            endpoint: "c-other".into(),
            ..me.clone()
        });
        ms.save_roster(&roster::sign(r, &me, &keys)).unwrap();
        ms.set_remote_control(on).unwrap();
        let inbox = MeshInbox {
            local: crate::mesh::deliver::LocalInbox::new(mgr.clone()),
            mgr,
            store,
            secrets,
            profiles_dir: profiles_dir.path().to_path_buf(),
            phone: test_phone(),
            bridge: test_bridge(),
            event_tx: Mutex::new(test_event_tx()),
            pairs: test_pairs(),
            live: test_live(),
            me: std::sync::OnceLock::new(),
            load: crate::sys::load::Sampler::new(
                Arc::new(std::time::Instant::now),
                Arc::new(|| Reading {
                    machine: Default::default(),
                    agents: vec![
                        crate::mesh::task::choose::AgentOffer {
                            name: "claude".into(),
                            signed_in: None,
                        },
                        crate::mesh::task::choose::AgentOffer {
                            name: "codex".into(),
                            signed_in: Some(false),
                        },
                    ],
                }),
            ),
        };
        (inbox, me_ep, profiles_dir)
    }

    /// 头一次问还没读到：回 `None`，不拿空清单冒充「一个都没装」。
    #[test]
    fn mesh_inbox_load_is_the_sample_plus_the_projects() {
        use crate::mesh::deliver::Inbox;
        let home = tempfile::tempdir().unwrap();
        let (inbox, _, _p) = mesh_inbox(home.path(), true);
        assert_eq!(inbox.load(), None);
        inbox.load.wait();
        let got = inbox.load().unwrap();
        assert_eq!(got.agents, ["claude"]);
        let want: Vec<String> = inbox
            .projects()
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(got.projects, want);
    }

    fn pin_repo(inbox: &MeshInbox, home: &Path) {
        let repo = home.join("proj");
        std::fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        recover(inbox.store.lock()).pin(&repo);
    }

    /// 探问要过开关；手机页那一路不认。没登录的 agent 报得出来，由派活那头去掉。
    #[test]
    fn a_probe_obeys_the_switch_and_says_what_this_computer_can_do() {
        use crate::mesh::deliver::Inbox;
        let probe = |p: &str| Request::TaskProbe { project: p.into() };
        for on in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let (inbox, _, _p) = mesh_inbox(home.path(), on);
            pin_repo(&inbox, home.path());
            match inbox.remote_call("c-other", probe("proj")) {
                Response::TaskOffer(o) => {
                    assert!(on && o.has_project && !o.project_busy);
                    let agents: Vec<_> =
                        o.agents.iter().map(|a| (a.name.as_str(), a.signed_in)).collect();
                    assert_eq!(agents, [("claude", None), ("codex", Some(false))]);
                }
                Response::Error(ErrorCode::RemoteControlOff) => assert!(!on),
                other => panic!("{other:?}"),
            }
            assert!(!inbox.offer("没有这个").has_project);
        }
        let home = tempfile::tempdir().unwrap();
        let r = handle_from(Origin::Http, home.path(), probe("proj"));
        assert!(matches!(r, Response::Error(ErrorCode::RemoteForbidden)), "{r:?}");
    }

    #[test]
    fn a_session_opened_for_a_task_carries_its_key() {
        use crate::mesh::deliver::Inbox;
        let home = tempfile::tempdir().unwrap();
        let (inbox, _, _p) = mesh_inbox(home.path(), true);
        pin_repo(&inbox, home.path());
        let dir = inbox.find_project("proj").unwrap();
        let e = inbox.open_session(&dir, "shell", "c-other/a1b2c3").unwrap_err();
        assert!(e.contains("shell"), "没有就绪标记的不开：{e}");
        inbox.mgr.register_profile(fake_agent());
        let id =
            inbox.mgr.create_for_task(&dir, "daemon-lock-fake", None, &[], "c-other/a1b2c3").unwrap();
        assert_eq!(inbox.task_sessions(), [(id, "c-other/a1b2c3".to_string())]);
    }

    #[test]
    fn only_ready_agents_are_reported() {
        let p = |name: &str, cmd: &str, extra: &str| {
            toml::from_str::<crate::profile::Profile>(&format!(
                "name = \"{name}\"\ncommand = [\"{cmd}\"]\nidle_pattern = \"x\"\n{extra}"
            ))
            .unwrap()
        };
        let all = vec![
            p("good", "here", "is_agent = true"),
            p("gone", "absent", "is_agent = true"),
            p("shellish", "here", "is_agent = false"),
            p("backend", "here", "is_agent = true\nbackend_only = true"),
            p("keyless", "here", "is_agent = true\n[secret]\nenv = \"K\""),
            p("keyed", "here", "is_agent = true\n[secret]\nenv = \"K\""),
        ];
        let got = ready_agents(&all, &|n| n == "keyed", &|c| c == "here");
        assert_eq!(got, ["good", "keyed"]);
    }

    #[test]
    fn mesh_inbox_projects_are_recent_and_pinned_as_projects_reports_them() {
        use crate::mesh::deliver::Inbox;
        let home = tempfile::tempdir().unwrap();
        let (inbox, _, _p) = mesh_inbox(home.path(), true);
        let got = inbox.projects();
        assert!(got.contains(&PathBuf::from("/w/recent")), "{got:?}");
        assert!(got.contains(&PathBuf::from("/w/pinned")), "{got:?}");
        // 钉住的项目远程也能在里面开会话。
        let resp = inbox.remote_call(
            "c-other",
            Request::Create {
                dir: "/w/pinned".into(),
                profile: "no-such-profile".into(),
                remember: false,
            },
        );
        assert!(
            !matches!(resp, Response::Error(ErrorCode::RemoteForbidden)),
            "授权该放行（建不建得成是另一回事）：{resp:?}"
        );
    }

    #[test]
    fn mesh_inbox_runs_a_whitelisted_call_from_a_member_when_the_switch_is_on() {
        use crate::mesh::deliver::Inbox;
        let home = tempfile::tempdir().unwrap();
        let (inbox, _, _p) = mesh_inbox(home.path(), true);
        let resp = inbox.remote_call("c-other", Request::List);
        assert!(matches!(resp, Response::Sessions(_)), "{resp:?}");
    }

    /// 开关是执行那一刻现读的：排在队里时被关掉，执行时就拒。
    #[test]
    fn mesh_inbox_refuses_everything_when_the_switch_is_off() {
        use crate::mesh::deliver::Inbox;
        let home = tempfile::tempdir().unwrap();
        let (inbox, _, _p) = mesh_inbox(home.path(), false);
        let resp = inbox.remote_call("c-other", Request::List);
        assert!(matches!(resp, Response::Error(ErrorCode::RemoteControlOff)), "{resp:?}");
    }

    #[test]
    fn mesh_inbox_refuses_off_whitelist_strangers_and_itself() {
        use crate::mesh::deliver::Inbox;
        let home = tempfile::tempdir().unwrap();
        let (inbox, me, _p) = mesh_inbox(home.path(), true);
        let kill = inbox.remote_call("c-other", Request::Kill { id: 1 });
        assert!(matches!(kill, Response::Error(ErrorCode::RemoteForbidden)), "{kill:?}");
        let set = inbox.remote_call("c-other", Request::RemoteControl { set: Some(false) });
        assert!(matches!(set, Response::Error(ErrorCode::RemoteForbidden)), "{set:?}");
        let stranger = inbox.remote_call("c-stranger", Request::List);
        assert!(
            matches!(stranger, Response::Error(ErrorCode::RemoteControlOff)),
            "{stranger:?}"
        );
        let myself = inbox.remote_call(&me, Request::List);
        assert!(matches!(myself, Response::Error(ErrorCode::RemoteControlOff)), "{myself:?}");
    }

    /// 远程只能在对方已有的项目里开会话。
    #[test]
    fn mesh_inbox_refuses_create_outside_the_projects() {
        use crate::mesh::deliver::Inbox;
        let home = tempfile::tempdir().unwrap();
        let (inbox, _, _p) = mesh_inbox(home.path(), true);
        let resp = inbox.remote_call(
            "c-other",
            Request::Create {
                dir: "/etc".into(),
                profile: "shell".into(),
                remember: false,
            },
        );
        assert!(matches!(resp, Response::Error(ErrorCode::RemoteForbidden)), "{resp:?}");
    }

    /// 排空只从本机 socket 上发起（在 `serve` 里分走）；从局域网手机页那一路
    /// 进 `handle` 的一律拒绝。
    #[test]
    fn drain_requests_are_refused_off_the_local_socket() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        for req in [
            Request::Drain {
                wait_s: 1,
                nudge_wait_s: 1,
                initiator: None,
                now: false,
                exe: None,
            },
            Request::DrainStatus { renew: true },
            Request::DrainCancel,
        ] {
            let resp = handle(
                req,
                &mgr,
                &store,
                &secrets,
                profiles_dir.path(),
                &test_phone(),
                &test_bridge(),
                &test_event_tx(),
                None,
                &test_pairs(),
                &test_live(),
                Origin::Local,
            );
            assert!(
                matches!(resp, Response::Error(ErrorCode::BadRequest(_))),
                "{resp:?}"
            );
        }
        assert!(!mgr.is_draining());
    }

    /// Ruling 3：`Request::PhoneStatus` 读的是共享状态槽，不是它自己现算的
    /// 东西——外面把槽里的值改了，请求立刻看到新值。
    #[test]
    fn phone_status_reads_the_shared_slot() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        let phone = Arc::new(Mutex::new(PhoneStatus {
            state: PhoneState::Paired,
            bot: Some("my_dct_bot".into()),
            owner: Some("lei".into()),
        }));

        let resp = handle(
            Request::PhoneStatus,
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &phone,
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        );

        match resp {
            Response::Phone(status) => {
                assert_eq!(status.state, PhoneState::Paired);
                assert_eq!(status.owner.as_deref(), Some("lei"));
            }
            other => panic!("期待 Response::Phone，得到 {other:?}"),
        }
    }

    /// `PhoneUnpair` 忘记主人、退回等配对，但**不**碰令牌——密钥仓里的
    /// `PHONE_TOKEN_KEY` 必须原样留着，用户只是想换一台手机，不是想关掉。
    ///
    /// **C2 的回归测试。** 以前这条测试只看 `phone` 那个给界面看的缓存，
    /// 从没验证过真正活着的 `Bridge` 有没有被改到——那正是审查发现的
    /// 漏洞：`phone` 显示"等配对"，但 `Bridge::owner` 里旧主人纹丝不动，
    /// 新手机永远配不上。这里真起一个 bridge（`owner` 先设成旧主人），
    /// 调用 `Request::PhoneUnpair` 之后直接问这个 bridge：陌生人现在
    /// 该能重新配对成功。
    #[test]
    fn phone_unpair_forgets_the_owner_but_keeps_the_token() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        recover(secrets.lock())
            .set(PHONE_TOKEN_KEY, "123456:AAH-tok")
            .unwrap();
        recover(secrets.lock()).set(PHONE_OWNER_KEY, "111").unwrap();
        let phone = Arc::new(Mutex::new(PhoneStatus {
            state: PhoneState::Paired,
            bot: Some("my_dct_bot".into()),
            owner: Some("lei".into()),
        }));
        let bridge_handle = crate::bridge::spawn(
            Arc::new(StubChannel),
            phone.clone(),
            Some(111),
            Box::new(|_| {}),
            None,
            None,
            None,
        );
        let bridge = Arc::new(Mutex::new(Some(bridge_handle)));

        let resp = handle(
            Request::PhoneUnpair,
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &phone,
            &bridge,
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        );

        match resp {
            Response::Phone(status) => {
                assert_eq!(status.state, PhoneState::WaitingForPairing);
                assert_eq!(status.owner, None, "换手机要忘掉旧主人");
            }
            other => panic!("期待 Response::Phone，得到 {other:?}"),
        }
        assert_eq!(
            recover(secrets.lock()).get(PHONE_TOKEN_KEY),
            Some("123456:AAH-tok"),
            "令牌不该被 Unpair 碰"
        );
        assert_eq!(
            recover(secrets.lock()).get(PHONE_OWNER_KEY),
            None,
            "持久化的主人必须被清掉，否则下次重启又把旧主人读回来"
        );
        let guard = recover(bridge.lock());
        let h = guard.as_ref().expect("bridge 不该被 Unpair 停掉");
        assert_eq!(
            h.accept(&crate::channel::Incoming {
                text: "新手机先发".into(),
                reply_to: None,
                chat_id: 222,
            }),
            crate::bridge::Accepted::Paired(222),
            "Unpair 必须真的改到活着的 Bridge，不能只改 phone 这个界面缓存"
        );
    }

    /// `PhoneDisable` 是真正的关掉：令牌从密钥仓里删掉，状态槽退回 `Off`。
    ///
    /// **C2 的回归测试。** 以前 disable 完全不碰轮询线程——令牌从磁盘上
    /// 删了，内存里的 `Bridge` 攥着自己那份 `Telegram` 克隆继续长轮询，
    /// 用户以为关掉了，找到这个用户名的人其实还能继续敲字。这里验证
    /// `PhoneDisable` 处理完之后，bridge 槽必须真的空了。
    #[test]
    fn phone_disable_deletes_the_token_and_resets_the_slot() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        recover(secrets.lock())
            .set(PHONE_TOKEN_KEY, "123456:AAH-tok")
            .unwrap();
        let phone = Arc::new(Mutex::new(PhoneStatus {
            state: PhoneState::Paired,
            bot: Some("my_dct_bot".into()),
            owner: Some("lei".into()),
        }));
        let bridge_handle = crate::bridge::spawn(
            Arc::new(StubChannel),
            phone.clone(),
            Some(111),
            Box::new(|_| {}),
            None,
            None,
            None,
        );
        let bridge = Arc::new(Mutex::new(Some(bridge_handle)));

        let resp = handle(
            Request::PhoneDisable,
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &phone,
            &bridge,
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        );

        match resp {
            Response::Phone(status) => assert_eq!(status.state, PhoneState::Off),
            other => panic!("期待 Response::Phone，得到 {other:?}"),
        }
        assert!(
            recover(bridge.lock()).is_none(),
            "关掉之后 bridge 槽必须真的空了，不能留着一个还在跑的轮询线程"
        );
        assert_eq!(
            recover(secrets.lock()).get(PHONE_TOKEN_KEY),
            None,
            "关掉之后令牌必须真的从磁盘上没了"
        );
    }

    /// `initial_phone_status`：密钥仓里有令牌就该是等配对，没有就是关着——
    /// 这是守护进程重启后，`PhoneStatus` 在 bridge 补上真实数据之前的诚实初值。
    #[test]
    fn initial_phone_status_follows_whether_a_token_is_stored() {
        let empty = SecretStore::load(&tempfile::tempdir().unwrap().path().join("secrets.toml"));
        assert_eq!(initial_phone_status(&empty).state, PhoneState::Off);

        let tmp = tempfile::tempdir().unwrap();
        let mut with_token = SecretStore::load(&tmp.path().join("secrets.toml"));
        with_token.set(PHONE_TOKEN_KEY, "tok").unwrap();
        assert_eq!(
            initial_phone_status(&with_token).state,
            PhoneState::WaitingForPairing
        );
    }

    /// `startup_bridge_owner`：密钥仓里有持久化的主人就读出来，没有（还
    /// 没配对过，或者是一个字都读不出来的垃圾值）就老实说 `None`——
    /// **绝不能因为解析失败就崩，也绝不能编一个假的主人出来**，两种情况
    /// 都只是"这次重启要重新走配对"，不是错误。
    #[test]
    fn startup_bridge_owner_distinguishes_absent_known_and_corrupt() {
        let empty = SecretStore::load(&tempfile::tempdir().unwrap().path().join("secrets.toml"));
        assert_eq!(startup_bridge_owner(&empty), StartupOwner::None);

        let tmp = tempfile::tempdir().unwrap();
        let mut with_owner = SecretStore::load(&tmp.path().join("secrets.toml"));
        with_owner.set(PHONE_OWNER_KEY, "555").unwrap();
        assert_eq!(startup_bridge_owner(&with_owner), StartupOwner::Known(555));

        // **F3 的钉子。** 键存在，但读不出一个合法的 chat id——这**不是**
        // "从没配过对"，不能退化成 `StartupOwner::None`。之前的实现用
        // `.and_then(...).ok()` 把这条路径悄悄合并进了 `None`，等于把
        // "配对信息坏了"错当成"可以随便谁来配对"，Ruling 9 明确禁止。
        let tmp2 = tempfile::tempdir().unwrap();
        let mut garbage = SecretStore::load(&tmp2.path().join("secrets.toml"));
        garbage.set(PHONE_OWNER_KEY, "这不是数字").unwrap();
        assert_eq!(
            startup_bridge_owner(&garbage),
            StartupOwner::Corrupt,
            "读不出来必须是一个明确的、配对不能开的状态，不能悄悄退化成 None"
        );
    }

    /// **F3 的端到端回归测试。** 密钥仓里有令牌，但持久化的 owner 是一条
    /// 读不出来的坏记录——`start_phone_bridge` 绝不能把这种情况当成
    /// "从没配过对"去打开配对：不该起任何 bridge（没有 bridge 就没有
    /// 任何人能被 `accept()` 判成主人，这是最强的保护），要把这件事说给
    /// 用户听，让他知道下一步该干什么。
    #[test]
    fn startup_refuses_to_open_pairing_when_the_persisted_owner_is_corrupt() {
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &tempfile::tempdir().unwrap().path().join("secrets.toml"),
        )));
        recover(secrets.lock())
            .set(PHONE_TOKEN_KEY, "123456:AAH-tok")
            .unwrap();
        recover(secrets.lock())
            .set(PHONE_OWNER_KEY, "这不是数字")
            .unwrap();
        let phone = test_phone();
        let bridge: Arc<Mutex<Option<crate::bridge::BridgeHandle>>> = Arc::new(Mutex::new(None));
        let mgr = Arc::new(SessionManager::new());

        start_phone_bridge(&secrets, &phone, &bridge, &mgr, &|_token| {
            Arc::new(StubChannel) as Arc<dyn crate::channel::Channel>
        });

        assert!(
            recover(bridge.lock()).is_none(),
            "配对信息读不出来时不该起任何 bridge——那等于把\"读不出来\"当成\"随便谁来都行\""
        );
        let st = recover(phone.lock());
        match &st.state {
            PhoneState::Broken(text) => {
                assert!(!text.is_empty());
                assert!(
                    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                    "该是写给人看的一句话: {text}"
                );
            }
            other => panic!("该停在 Broken，得到 {other:?}"),
        }
    }

    /// **C1 的端到端回归测试，钉在守护进程启动这条真实路径上。**
    ///
    /// 独立安全评审指出：`daemon.rs` 重启时如果把 `owner` 镶死成
    /// `None`（哪怕 `bridge.rs` 自己的 `accept()`/`drain_backlog` 完全
    /// 正确），配对照样会在每次重启后重新打开——持久化的主人从没被读
    /// 回来过。这条测试把 `start_phone_bridge`（真实启动路径 `run_with_
    /// manager` 用的同一个函数）跟一个不碰网络的假渠道接起来，直接问
    /// 起出来的那个 bridge：陌生人先发消息，该不该被拒。
    ///
    /// 如果有人把 `start_phone_bridge` 里的 `startup_bridge_owner(&s)`
    /// 改回硬编码的 `None`，这条测试必须失败——见任务报告里跑这个
    /// 变异之后的实际结果。
    #[test]
    fn startup_uses_the_persisted_owner_and_never_reopens_pairing() {
        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &tempfile::tempdir().unwrap().path().join("secrets.toml"),
        )));
        recover(secrets.lock())
            .set(PHONE_TOKEN_KEY, "123456:AAH-tok")
            .unwrap();
        recover(secrets.lock()).set(PHONE_OWNER_KEY, "555").unwrap();
        let phone = test_phone();
        let bridge: Arc<Mutex<Option<crate::bridge::BridgeHandle>>> = Arc::new(Mutex::new(None));
        let mgr = Arc::new(SessionManager::new());

        start_phone_bridge(&secrets, &phone, &bridge, &mgr, &|_token| {
            Arc::new(StubChannel) as Arc<dyn crate::channel::Channel>
        });

        let guard = recover(bridge.lock());
        let handle = guard
            .as_ref()
            .expect("密钥仓里有令牌，重启就该起一个 bridge");
        assert_eq!(
            handle.accept(&crate::channel::Incoming {
                text: "我抢在真主人前面".into(),
                reply_to: None,
                chat_id: 999,
            }),
            crate::bridge::Accepted::Rejected,
            "重启时如果不认持久化的 owner，这里会把陌生人判成 Paired——正是 C1"
        );
        assert_eq!(
            handle.accept(&crate::channel::Incoming {
                text: "我才是主人".into(),
                reply_to: None,
                chat_id: 555,
            }),
            crate::bridge::Accepted::FromOwner
        );
    }

    /// **端到端接线测试。** `bridge.rs` 的单元测试全部用 `Spy` 假装
    /// "敲字能力"和"文件记账"，从没验证过 `daemon.rs` 真的把
    /// `SessionManager` 和 journal 路径接给了 `Bridge`——这条测试走
    /// `start_phone_bridge`（真实启动路径），拿一个不碰网络的假渠道
    /// 喂它两条真实消息（`/use` 选中一个真的会话，再一条要说的话），
    /// 确认文字真的敲进了那个用真实 `PtySession` 起来的会话，而且
    /// journal 文件里真的多了一笔——这两件事合起来才说明 `Some(mgr.clone()
    /// as Arc<dyn SessionWriter>)` 和 `mgr.journal.path()` 这两行接线
    /// 是对的，不是编译器点头就完事。
    struct FakeChannel {
        get_me_result: Result<String, ChannelError>,
        poll_queue: Mutex<
            std::collections::VecDeque<
                std::result::Result<Vec<crate::channel::Incoming>, ChannelError>,
            >,
        >,
    }
    impl FakeChannel {
        fn new(get_me_result: Result<String, ChannelError>) -> FakeChannel {
            FakeChannel {
                get_me_result,
                poll_queue: Mutex::new(std::collections::VecDeque::new()),
            }
        }
        fn queue_poll(&self, r: std::result::Result<Vec<crate::channel::Incoming>, ChannelError>) {
            self.poll_queue.lock().unwrap().push_back(r);
        }
    }
    impl crate::channel::Channel for FakeChannel {
        fn send(
            &self,
            _to: i64,
            _text: &str,
        ) -> std::result::Result<crate::channel::MsgId, ChannelError> {
            Ok(0)
        }
        fn poll(
            &self,
            _timeout: Duration,
        ) -> std::result::Result<Vec<crate::channel::Incoming>, ChannelError> {
            self.poll_queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(Vec::new()))
        }
        fn get_me(&self) -> std::result::Result<String, ChannelError> {
            self.get_me_result.clone()
        }
        fn drain(&self, _timeout: Duration) -> std::result::Result<usize, ChannelError> {
            Ok(0)
        }
    }

    // 一个没有任何 pattern 的普通命令行会话——不是 agent，`create()` 不会
    // 要求它是 git 仓库，也不需要它真的表现出"在等输入"，`/use` 选中它
    // 靠的是编号本身，不靠 `waiting()`。
    fn plain_shell() -> Profile {
        Profile {
            ready_pattern: None,
            login_check: vec![],
            name: "daemon-wire-fake".into(),
            command: vec![crate::sys::testing::tool("cat")],
            is_agent: false,
            idle_pattern: None,
            busy_pattern: None,
            error_pattern: None,
            ask_pattern: None,
            activity_noise: Vec::new(),
            env: Default::default(),
            secret: None,
            install: None,
            login: None,
            headless: None,
            api: None,
            label: Default::default(),
            note: Default::default(),
            resume_args: Default::default(),
            session_id_args: Default::default(),
            resume_id_args: Default::default(),
            conversation_file: Default::default(),
            conversation_file_key: Default::default(),
            note_args: Default::default(),
            quota: None,
            pairable: false,
            backend_only: false,
        }
    }

    #[test]
    fn start_phone_bridge_wires_the_real_session_manager_and_journal() {
        let mgr = Arc::new(SessionManager::new());
        mgr.register_profile(plain_shell());
        let journal_dir = tempfile::tempdir().unwrap();
        let journal_path = journal_dir.path().join("sessions.log");
        mgr.journal.set_path(journal_path.clone());

        let dir = tempfile::tempdir().unwrap();
        let id = mgr
            .create(dir.path(), "daemon-wire-fake", None, &[])
            .unwrap();

        let secrets = Arc::new(Mutex::new(SecretStore::load(
            &tempfile::tempdir().unwrap().path().join("secrets.toml"),
        )));
        recover(secrets.lock())
            .set(PHONE_TOKEN_KEY, "123456:AAH-tok")
            .unwrap();
        // owner 已知：跳过配对，`FakeChannel` 发来的第一条消息直接算
        // `FromOwner`，走的是 dispatch() 里真正常见的那条腿。
        recover(secrets.lock()).set(PHONE_OWNER_KEY, "42").unwrap();
        let phone = test_phone();
        let bridge: Arc<Mutex<Option<crate::bridge::BridgeHandle>>> = Arc::new(Mutex::new(None));

        let ch = Arc::new(FakeChannel::new(Ok("bot".to_string())));
        ch.queue_poll(Ok(vec![crate::channel::Incoming {
            text: format!("/use {id}"),
            reply_to: None,
            chat_id: 42,
        }]));
        ch.queue_poll(Ok(vec![crate::channel::Incoming {
            text: "你好".into(),
            reply_to: None,
            chat_id: 42,
        }]));

        let ch_for_closure = ch.clone();
        start_phone_bridge(&secrets, &phone, &bridge, &mgr, &move |_token| {
            ch_for_closure.clone() as Arc<dyn crate::channel::Channel>
        });

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if mgr.screen_text_for_test(id).contains("你好") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "该把手机上收到的文字真的敲进真实的 SessionManager，屏幕上一直没出现"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // **C1 的回归测试。** 文字出现在屏幕上不足以证明这句话被真的
        // 提交了——`send_input` 把「写字符」和「按回车」拆成了两次调用
        // （`session.rs` 的注释），只做第一步的话文字会原样停在输入框里，
        // 屏幕上一样看得见，但 agent 根本没有开始跑这一轮。`plain_shell`
        // 这个 profile 是 `cat`：终端在行模式里先回显一遍敲进去的字，
        // 只有真的按了回车，`cat` 才读到这一行、再原样印一遍。所以「你好」
        // 出现两次 = 回车真的发出去了。（以前这里看的是状态翻成 Working；
        // 没有忙/闲标记的会话现在按回车之后一直是 Unknown，见
        // `session.rs::send_input`。）
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let text = mgr.screen_text_for_test(id);
            if text.matches("你好").count() >= 2 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "手机来的这句话必须被真的提交（按回车），不能只是敲进输入框：{text:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // journal 路径也接对了——`Bridge` 自己那本账本跟 `mgr.journal`
        // 用的是同一个文件。
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let text = std::fs::read_to_string(&journal_path).unwrap_or_default();
            if text.contains("typed session=") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "手机来的消息落地之后该在 journal 里留痕，跟会话生死记在同一个文件"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        crate::bridge::stop_current(&bridge);
    }

    /// 上架一个 `mgr` 不认识的会话 id：整条请求都要被拒绝，不能悄悄漏掉
    /// 那一路——老师上架了三路、屏幕上却只显示两路在播，而他不会知道
    /// 第三路去哪了。
    #[test]
    fn staging_an_unknown_session_id_is_refused_not_silently_dropped() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();

        let resp = handle(
            Request::LiveStart {
                ids: vec![999],
                names: vec!["不存在".into()],
            },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &test_live(),
            Origin::Local,
        );

        match resp {
            Response::Error(ErrorCode::LiveStagingRejected(
                LiveStagingProblem::UnknownSessions(ids),
            )) => {
                assert_eq!(ids, vec![999], "错误码该点名是哪个 id");
            }
            other => panic!("期待 LiveStagingRejected(UnknownSessions)，得到 {other:?}"),
        }
    }

    /// 造一个能上架的真会话——`live_start`/`live_restage` 都要先在
    /// `mgr.list()` 里认出这个 id 才肯往下走。跑的是 `cat`，不等任何输出。
    /// 临时目录得跟着返回，不然会话的工作目录当场失效。
    fn one_staged_session(mgr: &Arc<SessionManager>) -> (u32, tempfile::TempDir) {
        mgr.register_profile(plain_shell());
        let dir = tempfile::tempdir().unwrap();
        let id = mgr
            .create(dir.path(), "daemon-wire-fake", None, &[])
            .unwrap();
        (id, dir)
    }

    /// **取消最后一路不能变成一场 0 路的直播。** 中转对空 lanes 回 413，
    /// 而本地状态已经是「在播」了：推帧线程每 500ms 重试、永远被拒、
    /// `readiness` 永远 `Failed`——一个不会自己好转的死循环。
    #[test]
    fn staging_nothing_at_all_is_refused_before_it_becomes_a_zero_lane_broadcast() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        let live = test_live();

        let resp = handle(
            Request::LiveStart {
                ids: vec![],
                names: vec![],
            },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &live,
            Origin::Local,
        );

        assert!(
            matches!(
                resp,
                Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::Empty))
            ),
            "期待 LiveStagingRejected(Empty)，得到 {resp:?}"
        );
        assert!(live.info().id.is_empty(), "0 路的直播根本不该开起来");
    }

    /// 超过 `MAX_LANES` 同理：中转回 413，本地却以为在播。**校验要在守护
    /// 进程这一侧先做**，别把一个必然失败的请求交给推帧线程去无限重试。
    #[test]
    fn staging_more_lanes_than_the_relay_accepts_is_refused_locally() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        let live = test_live();
        let n = dct_link::live::MAX_LANES + 1;

        let resp = handle(
            Request::LiveStart {
                ids: (0..n as u32).collect(),
                names: (0..n).map(|i| format!("第 {i} 路")).collect(),
            },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &live,
            Origin::Local,
        );

        match resp {
            Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::TooMany {
                max,
                got,
            })) => {
                assert_eq!(max, dct_link::live::MAX_LANES, "错误码该带上上限是几路");
                assert_eq!(got, n, "错误码该带上这次是几路");
            }
            other => panic!("期待 LiveStagingRejected(TooMany)，得到 {other:?}"),
        }
        assert!(live.info().id.is_empty(), "超上限的直播根本不该开起来");
    }

    /// `LiveRestage` 换 lanes 但**链接一个字都不变**——这正是它跟
    /// `LiveStart` 唯一的区别，也是它存在的全部理由。
    #[test]
    fn restaging_through_the_daemon_keeps_the_same_link() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        let (id, _dir) = one_staged_session(&mgr);
        let live = test_live();
        let first = live.start(vec![(id, "后端".into())]);

        let resp = handle(
            Request::LiveRestage {
                ids: vec![id],
                names: vec!["改了名字的后端".into()],
            },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &live,
            Origin::Local,
        );

        match resp {
            Response::Live(info) => {
                assert_eq!(info.id, first.id, "改上架换了 id，全班的链接就作废了");
                assert_eq!(info.url, first.url, "链接必须一个字都不变");
                assert_eq!(
                    info.staged,
                    vec![(id, "改了名字的后端".to_string())],
                    "新的上架名单没生效"
                );
            }
            other => panic!("期待 Response::Live，得到 {other:?}"),
        }
    }

    /// **没配中转就不开播。** 不拒绝的话，守护进程照样生成一条链接、把状态
    /// 设成「在播」，老师拿着一条 host 是空的链接发给全班，推帧线程却无处
    /// 可推——屏幕上挂着一场永远连不上的直播。拒绝要报码，不组句。
    #[test]
    fn starting_a_broadcast_without_a_relay_is_refused() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        let (id, _dir) = one_staged_session(&mgr);
        let live = Arc::new(crate::live::LiveState::new(None));

        let resp = handle(
            Request::LiveStart {
                ids: vec![id],
                names: vec!["前端".into()],
            },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &live,
            Origin::Local,
        );

        assert!(
            matches!(resp, Response::Error(ErrorCode::LiveRelayNotConfigured)),
            "期待 LiveRelayNotConfigured，得到 {resp:?}"
        );
        assert!(live.info().id.is_empty(), "没有中转不该开出一场直播");
    }

    /// **路名太长就截短，不让整场直播被中转拒掉。** 中转只收
    /// `MAX_LANE_NAME_CHARS` 个字符以内的路名（超了回 413），而名字是界面或
    /// 课堂管理台起的——一个长名字的学生不该让老师拿到一条推不上画面的链接。
    /// 截短是看得见的：老师面板上显示的就是截短后的那个名字，带省略号。
    #[test]
    fn a_lane_name_longer_than_the_relay_accepts_is_shortened_visibly() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        let (id, _dir) = one_staged_session(&mgr);
        let live = test_live();
        let long = "名".repeat(dct_link::live::MAX_LANE_NAME_CHARS + 10);

        let resp = handle(
            Request::LiveStart {
                ids: vec![id],
                names: vec![long],
            },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &live,
            Origin::Local,
        );

        let Response::Live(info) = resp else {
            panic!("期待 Response::Live，得到 {resp:?}")
        };
        let name = &info.staged[0].1;
        assert_eq!(name.chars().count(), dct_link::live::MAX_LANE_NAME_CHARS);
        assert!(name.ends_with('…'), "截短要看得出来：{name}");
    }

    /// 没在播的时候改上架：说出来，不许悄悄开一场新的直播——那正是这条
    /// 协议要避免的事。
    #[test]
    fn restaging_while_nothing_is_live_is_refused_not_silently_started() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        let (id, _dir) = one_staged_session(&mgr);
        let live = test_live();

        let resp = handle(
            Request::LiveRestage {
                ids: vec![id],
                names: vec!["前端".into()],
            },
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &live,
            Origin::Local,
        );

        assert!(
            matches!(
                resp,
                Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::NotLive))
            ),
            "期待 LiveStagingRejected(NotLive)，得到 {resp:?}"
        );
        assert!(live.info().id.is_empty(), "restage 不该凭空开出一场直播");
    }

    /// **停播必须答 `Response::Live` 的空状态，不能答 `Response::Ok`。**
    /// 界面只认 `Response::Live(info)`（`ui::live::stop_live`），拿它把
    /// `App::live` 清掉；答 `Ok` 的话直播真停了，屏幕却弹「请求失败」而且
    /// 继续常驻「● 正在直播」——屏幕说在播而其实没播。
    #[test]
    fn stopping_the_broadcast_answers_with_the_empty_live_state() {
        let (mgr, store, secrets, profiles_dir) = bare_handle_deps();
        let live = test_live();
        live.start(vec![(1, "前端".into())]);

        let resp = handle(
            Request::LiveStop,
            &mgr,
            &store,
            &secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            &live,
            Origin::Local,
        );

        match resp {
            Response::Live(info) => {
                assert!(info.id.is_empty(), "停播之后不该还留着一个房间 id：{info:?}");
                assert!(info.url.is_empty(), "停播之后不该还留着链接");
                assert!(info.staged.is_empty(), "停播之后不该还留着上架名单");
            }
            other => panic!("停播该答 Response::Live 的空状态，得到 {other:?}"),
        }
    }

    /// 公开/取消公开/发凭证三条请求，都走同一个 `handle`。
    fn live_call(
        req: Request,
        secrets: &Arc<Mutex<SecretStore>>,
        live: &Arc<crate::live::LiveState>,
    ) -> Response {
        let (mgr, store, _, profiles_dir) = bare_handle_deps();
        handle(
            req,
            &mgr,
            &store,
            secrets,
            profiles_dir.path(),
            &test_phone(),
            &test_bridge(),
            &test_event_tx(),
            None,
            &test_pairs(),
            live,
            Origin::Local,
        )
    }

    /// 多电脑这几条从 HTTP 上来（`web` 为 `None` 那一路）一律拒绝。
    #[test]
    fn mesh_requests_are_refused_off_the_local_socket() {
        let (_, _, secrets, _) = bare_handle_deps();
        for req in [
            Request::MeshStatus,
            Request::MeshLogin,
            Request::MeshJoin {
                code: "482913".into(),
                name: String::new(),
            },
            Request::MeshInvite,
            Request::MeshInviteCancel,
            Request::MeshRemove { name: "x".into() },
            Request::MeshRename {
                name: "x".into(),
                new_name: "y".into(),
            },
            Request::MeshPeers,
            Request::MeshSend {
                to: "pc/s".into(),
                text: "t".into(),
                from_session: None,
            },
            Request::TaskSend {
                to: "pc/s".into(),
                text: "t".into(),
                timeout_s: 60,
                from_session: None,
            },
            Request::TaskList,
            Request::TaskCancel {
                id: "a1b2c3".into(),
                from_session: None,
            },
            Request::TaskDone {
                id: "a1b2c3".into(),
                text: "t".into(),
                failed: false,
                from_session: Some(1),
            },
        ] {
            let resp = live_call(req, &secrets, &test_live());
            assert!(
                matches!(resp, Response::Error(ErrorCode::BadRequest(_))),
                "{resp:?}"
            );
        }
    }

    #[test]
    fn live_publish_without_a_key_is_refused_with_a_code() {
        let (_, _, secrets, _) = bare_handle_deps();
        let live = test_live();
        live.start(vec![(1, "一".into())]);
        let resp = live_call(
            Request::LivePublish {
                title: "课".into()
            },
            &secrets,
            &live,
        );
        assert!(
            matches!(resp, Response::Error(ErrorCode::LivePublishKeyMissing)),
            "{resp:?}"
        );
        assert_eq!(
            live.info().public,
            crate::proto::LivePublic::Private,
            "没钥匙不该留下公开意图"
        );
    }

    #[test]
    fn live_publish_uses_the_stored_key_and_truncates_the_title() {
        let (_, _, secrets, _) = bare_handle_deps();
        recover(secrets.lock())
            .set(crate::secrets::LIVE_PUBLISH_KEY, "the-stored-key")
            .unwrap();
        let live = test_live();
        live.start(vec![(1, "一".into())]);
        let long = format!(
            "  {}  ",
            "字".repeat(dct_link::live::MAX_PUBLIC_TITLE_CHARS + 5)
        );
        let resp = live_call(Request::LivePublish { title: long }, &secrets, &live);
        assert!(
            !serde_json::to_string(&resp)
                .unwrap()
                .contains("the-stored-key"),
            "发布密钥不许出现在响应里"
        );
        let Response::Live(info) = resp else {
            panic!("{resp:?}")
        };
        let crate::proto::LivePublic::Pending { title } = info.public else {
            panic!("{:?}", info.public)
        };
        assert_eq!(
            title,
            "字".repeat(dct_link::live::MAX_PUBLIC_TITLE_CHARS),
            "要先去掉首尾空白再截断"
        );
    }

    #[test]
    fn live_publish_needs_a_live_room() {
        let (_, _, secrets, _) = bare_handle_deps();
        recover(secrets.lock())
            .set(crate::secrets::LIVE_PUBLISH_KEY, "k")
            .unwrap();
        let resp = live_call(
            Request::LivePublish {
                title: "课".into()
            },
            &secrets,
            &test_live(),
        );
        assert!(
            matches!(
                resp,
                Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::NotLive))
            ),
            "{resp:?}"
        );
    }

    /// M3：界面本来在填标题那步就拦了空标题（`edit_live_input`），这里是
    /// 协议层的兜底——标题去首尾空白、截断之后要是空的，直接拒掉，
    /// **不摸 `LiveState`**：不能把一个空标题当成一次合法的公开意图记
    /// 下来，也不能把已经在播的公开状态悄悄改掉。
    #[test]
    fn live_publish_refuses_a_title_that_is_empty_after_trimming() {
        let (_, _, secrets, _) = bare_handle_deps();
        recover(secrets.lock())
            .set(crate::secrets::LIVE_PUBLISH_KEY, "k")
            .unwrap();
        let live = test_live();
        live.start(vec![(1, "一".into())]);
        live.publish("原标题".into(), "k".into());
        let before = live.info().public;

        let resp = live_call(
            Request::LivePublish {
                title: "   ".into(),
            },
            &secrets,
            &live,
        );
        assert!(
            matches!(resp, Response::Error(ErrorCode::BadRequest(_))),
            "{resp:?}"
        );
        assert_eq!(
            live.info().public,
            before,
            "空标题被拒之后不该动到既有的公开状态"
        );
    }

    #[test]
    fn live_unpublish_answers_the_private_state_and_needs_a_room() {
        let (_, _, secrets, _) = bare_handle_deps();
        let live = test_live();
        let resp = live_call(Request::LiveUnpublish, &secrets, &live);
        assert!(
            matches!(
                resp,
                Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::NotLive))
            ),
            "{resp:?}"
        );
        live.start(vec![(1, "一".into())]);
        live.publish("课".into(), "k".into());
        let resp = live_call(Request::LiveUnpublish, &secrets, &live);
        let Response::Live(info) = resp else {
            panic!("{resp:?}")
        };
        assert_eq!(info.public, crate::proto::LivePublic::Private);
    }

    #[test]
    fn a_grant_needs_a_live_room() {
        let (_, _, secrets, _) = bare_handle_deps();
        let live = test_live();
        let resp = live_call(Request::LivePublishGrant, &secrets, &live);
        assert!(
            matches!(
                resp,
                Response::Error(ErrorCode::LiveStagingRejected(LiveStagingProblem::NotLive))
            ),
            "{resp:?}"
        );
        live.start(vec![(1, "一".into())]);
        let resp = live_call(Request::LivePublishGrant, &secrets, &live);
        let Response::LiveGrant(crate::proto::LiveGrantToken(g)) = resp else {
            panic!("{resp:?}")
        };
        assert_eq!(Some(g), live.grant());
    }
}

#[cfg(test)]
mod web_tests {
    use super::*;
    use crate::proto::WebInfo;

    /// `handle()` 那一串参数在测试里要用四遍，打包成一个结构体传——
    /// 返回一个八元组的话 clippy 也有话说，而且调用点全是 `.0`/`.3` 这种
    /// 读不出意思的下标。
    struct Fx {
        mgr: Arc<SessionManager>,
        store: Arc<Mutex<Store>>,
        secrets: Arc<Mutex<SecretStore>>,
        profiles_dir: PathBuf,
        phone: Arc<Mutex<PhoneStatus>>,
        bridge: Arc<Mutex<Option<crate::bridge::BridgeHandle>>>,
        tx: std::sync::mpsc::Sender<Event>,
        pairs: Arc<Mutex<PairTable>>,
        live: Arc<crate::live::LiveState>,
        /// 临时目录得跟着 fixture 活着，不然 secrets/projects 的路径当场失效。
        _dir: tempfile::TempDir,
    }

    impl Fx {
        fn enable(&self, web: Option<&Arc<Mutex<Option<crate::web::Server>>>>) -> Response {
            // 绑回环：绑 `0.0.0.0` 会弹防火墙授权框，系统在有人点它之前把
            // 这次调用按住，测试白等五秒（见 `WEB_BIND`）。
            web_enable(
                "127.0.0.1:0",
                web,
                &self.mgr,
                &self.store,
                &self.secrets,
                &self.profiles_dir,
                &self.phone,
                &self.bridge,
                &self.tx,
                &self.pairs,
                &self.live,
            )
        }
    }

    fn fixtures() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let secrets = SecretStore::load(&dir.path().join("secrets.toml"));
        Fx {
            mgr: Arc::new(SessionManager::new()),
            store: Arc::new(Mutex::new(Store::load(&dir.path().join("projects.json")))),
            secrets: Arc::new(Mutex::new(secrets)),
            profiles_dir: dir.path().join("profiles"),
            phone: Arc::new(Mutex::new(PhoneStatus {
                state: PhoneState::Off,
                bot: None,
                owner: None,
            })),
            bridge: Arc::new(Mutex::new(None)),
            tx: std::sync::mpsc::channel().0,
            pairs: Arc::new(Mutex::new(BTreeMap::new())),
            live: Arc::new(crate::live::LiveState::new("https://x".to_string())),
            _dir: dir,
        }
    }

    /// **手机开不了、也关不了那个监听口，更问不出那条带令牌的地址。**
    ///
    /// `web` 是 `None` 就代表「这条请求是从 HTTP 上来的」。这条边界要是漏了，
    /// 任何一个连得上那个端口的人都能把地址连同令牌问出来——而令牌就是
    /// 全部的门禁。
    #[test]
    fn requests_arriving_over_http_can_never_touch_the_listener() {
        let fx = fixtures();
        for resp in [
            web_status(None, &fx.secrets),
            fx.enable(None),
            web_disable(None),
        ] {
            assert!(
                matches!(resp, Response::Error(_)),
                "从 HTTP 上来的请求必须被拒，实际 {resp:?}"
            );
        }
    }

    /// 开、问、关一整圈。**绑回环**：绑 `0.0.0.0` 会弹防火墙授权框，
    /// 系统在用户点之前把调用按住，测试会白等五秒（见 `WEB_BIND`）。
    #[test]
    fn enabling_starts_a_listener_and_disabling_stops_it() {
        let fx = fixtures();
        let web: Arc<Mutex<Option<crate::web::Server>>> = Arc::new(Mutex::new(None));

        assert!(matches!(
            web_status(Some(&web), &fx.secrets),
            Response::Web(WebInfo { on: false, .. })
        ));

        let on = fx.enable(Some(&web));
        assert!(matches!(on, Response::Web(WebInfo { on: true, .. })));
        let addr = recover(web.lock()).as_ref().unwrap().addr();
        assert!(
            std::net::TcpStream::connect(addr).is_ok(),
            "开了之后该连得上 {addr}"
        );
        let closed = recover(web.lock()).as_ref().unwrap().closed_flag();

        assert!(matches!(
            web_disable(Some(&web)),
            Response::Web(WebInfo { on: false, .. })
        ));
        // 不从外面再连一次：端口一放掉，并行的别的测试可能马上绑上去
        // （见 `web::Server::closed`）。
        assert!(
            closed.load(std::sync::atomic::Ordering::SeqCst),
            "关了之后监听套接字还在：{addr}"
        );
    }

    /// **再开一次不换端口。** 换了的话，用户手机上那个已经打开的页面会
    /// 突然连不上，而屏幕上不会有任何东西解释为什么。
    #[test]
    fn enabling_twice_keeps_the_same_address() {
        let fx = fixtures();
        let web: Arc<Mutex<Option<crate::web::Server>>> = Arc::new(Mutex::new(None));
        fx.enable(Some(&web));
        let first = recover(web.lock()).as_ref().unwrap().addr();
        fx.enable(Some(&web));
        let second = recover(web.lock()).as_ref().unwrap().addr();
        assert_eq!(first, second, "重复开启换了端口，手机上那一页会掉线");
        web_disable(Some(&web));
    }

    /// 令牌活过一次开关。**换令牌 = 已经扫过码的手机全部失效**，
    /// 而用户完全不知道为什么手机上突然要重新扫。
    #[test]
    fn the_token_survives_being_switched_off_and_on() {
        let fx = fixtures();
        let web: Arc<Mutex<Option<crate::web::Server>>> = Arc::new(Mutex::new(None));
        fx.enable(Some(&web));
        let first = recover(fx.secrets.lock())
            .get(crate::secrets::WEB_TOKEN_KEY)
            .unwrap()
            .to_string();
        web_disable(Some(&web));
        fx.enable(Some(&web));
        let second = recover(fx.secrets.lock())
            .get(crate::secrets::WEB_TOKEN_KEY)
            .unwrap()
            .to_string();
        assert_eq!(first, second, "关了再开换了令牌，扫过码的手机全掉线");
        web_disable(Some(&web));
    }
}

#[cfg(test)]
mod mesh_tests {
    use super::*;
    use crate::mesh::login::{RELAY_TOKEN_EXP_KEY, RELAY_TOKEN_KEY};
    use std::io::Read as _;
    use std::time::Instant;

    /// 一个只会回「这一轮没东西」的假中转，记下每次轮询带来的 `AuthFrame`。
    fn fake_relay() -> (String, Arc<Mutex<Vec<dct_link::AuthFrame>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { break };
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; len];
                let _ = reader.read_exact(&mut body);
                if line.contains(dct_link::PATH_POLL) {
                    if let Ok(a) = serde_json::from_slice(&body) {
                        s.lock().unwrap().push(a);
                    }
                }
                let payload = r#"{"envelope":null}"#;
                let _ = write!(
                    conn,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn home() -> (tempfile::TempDir, PathBuf, Arc<Mutex<SecretStore>>) {
        let t = tempfile::tempdir().unwrap();
        let socket = t.path().join("daemon.sock");
        let secrets = Arc::new(Mutex::new(SecretStore::load(&secrets_path_for_socket(
            &socket,
        ))));
        (t, socket, secrets)
    }

    #[test]
    fn no_relay_token_means_no_mesh_and_nothing_on_disk() {
        let (t, socket, secrets) = home();
        assert!(start_mesh(&socket, &secrets, &t.path().join("profiles"), None, None).is_none());
        assert!(
            !crate::mesh::store::dir_for_socket(&socket).exists(),
            "没登录过就不该生成钥匙"
        );
    }

    /// 有令牌就真的连上中转：从 `config.toml` 读地址，拿本机钥匙算出来的
    /// 端点和 secrets 里的令牌去轮询。
    #[test]
    fn a_relay_token_starts_a_real_connection_with_this_machines_endpoint() {
        let (t, socket, secrets) = home();
        let (relay, seen) = fake_relay();
        std::fs::write(
            crate::config::config_path_for_socket(&socket),
            format!("[mesh]\nrelay = \"{relay}\"\n"),
        )
        .unwrap();
        {
            let mut s = secrets.lock().unwrap();
            s.set(RELAY_TOKEN_KEY, "relay-tok").unwrap();
            // 还剩很久：这条测试里续期不该去打网关。
            s.set(RELAY_TOKEN_EXP_KEY, &u64::MAX.to_string()).unwrap();
        }

        let rt = start_mesh(&socket, &secrets, &t.path().join("profiles"), None, None).expect("该起来");
        let endpoint = rt.mesh.lock().unwrap().endpoint().to_string();
        assert!(endpoint.starts_with("c-"));
        let dir = crate::mesh::store::dir_for_socket(&socket);
        assert!(dir.join("sign.key").exists() && dir.join("kx.key").exists());

        let deadline = Instant::now() + Duration::from_secs(10);
        let auth = loop {
            if let Some(a) = seen.lock().unwrap().first().cloned() {
                break a;
            }
            assert!(Instant::now() < deadline, "没等到轮询");
            std::thread::sleep(Duration::from_millis(20));
        };
        rt.link.stop();
        assert_eq!(auth.endpoint.as_str(), endpoint);
        assert_eq!(auth.token, "relay-tok");
        assert_eq!(auth.kind, dct_link::EndpointKind::Computer);
    }

    fn ctl_for(socket: &Path) -> MeshCtl {
        // 连接线程要连的地址：一个马上拒绝的本机端口，测试不碰真网络。
        std::fs::write(
            crate::config::config_path_for_socket(socket),
            "[mesh]\nrelay = \"http://127.0.0.1:9\"\n",
        )
        .unwrap();
        MeshCtl {
            socket: socket.to_path_buf(),
            journal_path: None,
            inbox: None,
            slot: Mutex::new(None),
        }
    }

    /// 还没登录（没有中转）时调别的电脑：说连不上那台，不挂着。
    #[test]
    fn remote_call_before_login_is_unavailable() {
        let (_t, socket, _secrets) = home();
        let ctl = ctl_for(&socket);
        let mgr = SessionManager::new();
        let resp = handle_remote(
            Request::RemoteCall {
                peer: "Mac".into(),
                req: Box::new(Request::List),
            },
            &mgr,
            &ctl,
        );
        assert!(
            matches!(resp, Response::Error(ErrorCode::RemoteUnavailable { ref peer }) if peer == "Mac"),
            "{resp:?}"
        );
    }

    fn no_network(_: &str, _: &str, _: &str) -> Result<(u16, String), String> {
        panic!("这条路径不该打网关")
    }

    fn mesh_call(
        req: Request,
        ctl: &MeshCtl,
        secrets: &Arc<Mutex<SecretStore>>,
        profiles: &Path,
        transport: crate::mesh::login::Transport,
    ) -> Response {
        handle_mesh(req, ctl, secrets, profiles, transport)
    }

    /// 没登录时问状态：如实说没登录，**不生成钥匙**。
    #[test]
    fn mesh_status_before_login_touches_nothing() {
        let (t, socket, secrets) = home();
        let ctl = ctl_for(&socket);
        let r = mesh_call(
            Request::MeshStatus,
            &ctl,
            &secrets,
            &t.path().join("profiles"),
            &no_network,
        );
        let Response::Mesh(v) = r else {
            panic!("{r:?}")
        };
        assert!(!v.logged_in && !v.in_group);
        assert!(!crate::mesh::store::dir_for_socket(&socket)
            .join("sign.key")
            .exists());
        for req in [
            Request::MeshInvite,
            Request::MeshInviteCancel,
            Request::MeshRemove { name: "x".into() },
            Request::MeshRename {
                name: "x".into(),
                new_name: "y".into(),
            },
            Request::MeshPeers,
            Request::MeshSend {
                to: "pc/s".into(),
                text: "t".into(),
                from_session: None,
            },
            Request::TaskSend {
                to: "pc/s".into(),
                text: "t".into(),
                timeout_s: 60,
                from_session: None,
            },
            Request::TaskList,
            Request::TaskCancel {
                id: "a1b2c3".into(),
                from_session: None,
            },
            Request::TaskDone {
                id: "a1b2c3".into(),
                text: "t".into(),
                failed: false,
                from_session: Some(1),
            },
        ] {
            let r = mesh_call(req, &ctl, &secrets, &t.path().join("profiles"), &no_network);
            assert!(
                matches!(
                    r,
                    Response::Error(ErrorCode::Mesh(crate::proto::MeshProblem::NotLoggedIn))
                ),
                "{r:?}"
            );
        }
    }

    #[test]
    fn mesh_login_without_a_dc_account_says_to_pair_first() {
        let (t, socket, secrets) = home();
        let ctl = ctl_for(&socket);
        let r = mesh_call(
            Request::MeshLogin,
            &ctl,
            &secrets,
            &t.path().join("profiles"),
            &no_network,
        );
        assert!(
            matches!(
                r,
                Response::Error(ErrorCode::Mesh(crate::proto::MeshProblem::NoDcAccount))
            ),
            "{r:?}"
        );
        assert!(recover(ctl.slot.lock()).is_none());
    }

    /// 登录：拿 DC 的 key 按本机端点换令牌、存下、起连接、建只有自己的组。
    /// 再登录一次：连接不重起，只换令牌。
    #[test]
    fn mesh_login_stores_the_token_starts_the_link_and_makes_a_group() {
        let (t, socket, secrets) = home();
        let ctl = ctl_for(&socket);
        secrets.lock().unwrap().set("dc", "sk-dc").unwrap();
        let calls = Mutex::new(Vec::<(String, String, String)>::new());
        let n = std::sync::atomic::AtomicU32::new(0);
        let fake = |url: &str, bearer: &str, body: &str| {
            calls
                .lock()
                .unwrap()
                .push((url.into(), bearer.into(), body.into()));
            let i = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok((200, format!(r#"{{"token":"tok-{i}","exp":{}}}"#, u64::MAX / 2)))
        };
        let r = mesh_call(
            Request::MeshLogin,
            &ctl,
            &secrets,
            &t.path().join("profiles"),
            &fake,
        );
        let Response::Mesh(v) = r else {
            panic!("{r:?}")
        };
        assert!(v.logged_in && v.in_group);
        assert_eq!(v.members.len(), 1);
        assert!(v.members[0].is_me);
        assert!(v.endpoint.starts_with("c-"));
        {
            let c = calls.lock().unwrap();
            assert_eq!(c.len(), 1);
            assert!(c[0].0.ends_with("/admin/api/relay/token"));
            assert_eq!(c[0].1, "sk-dc");
            assert!(c[0].2.contains(&v.endpoint), "按本机端点换");
        }
        assert_eq!(
            secrets.lock().unwrap().get(RELAY_TOKEN_KEY),
            Some("tok-0")
        );
        let dir = crate::mesh::store::dir_for_socket(&socket);
        assert!(dir.join("roster.json").exists());

        let r = mesh_call(
            Request::MeshLogin,
            &ctl,
            &secrets,
            &t.path().join("profiles"),
            &fake,
        );
        assert!(matches!(r, Response::Mesh(_)), "{r:?}");
        let slot = recover(ctl.slot.lock());
        let rt = slot.as_ref().unwrap();
        assert_eq!(rt.token.get(), "tok-1", "在跑的连接换上了新令牌");
        assert_eq!(rt.mesh.lock().unwrap().roster.as_ref().unwrap().roster.version, 1);
        rt.link.stop();
    }

    /// 开会话时那段留言说明要的名字：没登录是 `None`（盖掉旧值），登录之后
    /// 就是名单上这台电脑的名字，语言跟着 `settings.json`。
    #[test]
    fn refresh_peer_note_follows_the_mesh_login() {
        let (t, socket, secrets) = home();
        let ctl = ctl_for(&socket);
        let mgr = SessionManager::new();
        mgr.set_machine_name(Some("stale".into()));
        refresh_peer_note(&ctl, &mgr);
        assert_eq!(mgr.machine_name(), None, "没登录就不该有名字");

        secrets.lock().unwrap().set("dc", "sk-dc").unwrap();
        let fake = |_: &str, _: &str, _: &str| {
            Ok((200, format!(r#"{{"token":"tok","exp":{}}}"#, u64::MAX / 2)))
        };
        let r = mesh_call(
            Request::MeshLogin,
            &ctl,
            &secrets,
            &t.path().join("profiles"),
            &fake,
        );
        let Response::Mesh(v) = r else {
            panic!("{r:?}")
        };
        assert!(!v.name.is_empty());
        refresh_peer_note(&ctl, &mgr);
        assert_eq!(mgr.machine_name(), Some(v.name.clone()));
        recover(ctl.slot.lock()).as_ref().unwrap().link.stop();
    }

    #[test]
    fn mesh_login_passes_the_gateways_reason_through() {
        let (t, socket, secrets) = home();
        let ctl = ctl_for(&socket);
        secrets.lock().unwrap().set("dc", "sk-dc").unwrap();
        let r = mesh_call(
            Request::MeshLogin,
            &ctl,
            &secrets,
            &t.path().join("profiles"),
            &|_, _, _| Ok((404, String::new())),
        );
        assert_eq!(
            format!("{r:?}"),
            format!(
                "{:?}",
                Response::Error(ErrorCode::Mesh(crate::proto::MeshProblem::LoginFailed(
                    "服务器还没开放多电脑功能".into()
                )))
            )
        );
        assert!(recover(ctl.slot.lock()).is_none());
        assert_eq!(secrets.lock().unwrap().get(RELAY_TOKEN_KEY), None);
    }

    /// `dct join <码>` 在还没登录的电脑上：先登录（要 DC 账号），再找发邀请
    /// 的电脑。没配对 DC 就停在登录那一步，什么都不生成。
    #[test]
    fn mesh_join_logs_in_first_and_needs_a_dc_account() {
        let (t, socket, secrets) = home();
        std::fs::write(
            crate::config::config_path_for_socket(&socket),
            "[mesh]\nrelay = \"http://127.0.0.1:9\"\n",
        )
        .unwrap();
        let ctl = ctl_for(&socket);
        let join = || Request::MeshJoin {
            code: "482913".into(),
            name: String::new(),
        };
        let r = mesh_call(join(), &ctl, &secrets, &t.path().join("profiles"), &no_network);
        assert!(
            matches!(
                r,
                Response::Error(ErrorCode::Mesh(crate::proto::MeshProblem::NoDcAccount))
            ),
            "{r:?}"
        );
        assert!(recover(ctl.slot.lock()).is_none());
        assert!(!crate::mesh::store::dir_for_socket(&socket)
            .join("sign.key")
            .exists());

        secrets.lock().unwrap().set("dc", "sk-dc").unwrap();
        let fake = |_: &str, _: &str, _: &str| {
            Ok((200, format!(r#"{{"token":"tok","exp":{}}}"#, u64::MAX / 2)))
        };
        let r = mesh_call(join(), &ctl, &secrets, &t.path().join("profiles"), &fake);
        // 登录成了；中转连不上（127.0.0.1:9），问不到任何电脑。
        assert!(
            matches!(
                r,
                Response::Error(ErrorCode::Mesh(crate::proto::MeshProblem::NoInvite {
                    unanswered: 0
                }))
            ),
            "{r:?}"
        );
        assert_eq!(secrets.lock().unwrap().get(RELAY_TOKEN_KEY), Some("tok"));
        let slot = recover(ctl.slot.lock());
        slot.as_ref().expect("join 顺手登录了").link.stop();
    }

    /// 登录之后才能出码；出了码 `MeshStatus` 里看得到，收回之后就没了。
    #[test]
    fn mesh_invite_hands_out_a_code_that_status_shows_until_cancelled() {
        let (t, socket, secrets) = home();
        std::fs::write(
            crate::config::config_path_for_socket(&socket),
            "[mesh]\nrelay = \"http://127.0.0.1:9\"\n",
        )
        .unwrap();
        let ctl = ctl_for(&socket);
        let profiles = t.path().join("profiles");
        secrets.lock().unwrap().set("dc", "sk-dc").unwrap();
        let fake = |_: &str, _: &str, _: &str| {
            Ok((200, format!(r#"{{"token":"tok","exp":{}}}"#, u64::MAX / 2)))
        };
        assert!(matches!(
            mesh_call(Request::MeshLogin, &ctl, &secrets, &profiles, &fake),
            Response::Mesh(_)
        ));
        let Response::MeshInvite(v) =
            mesh_call(Request::MeshInvite, &ctl, &secrets, &profiles, &no_network)
        else {
            panic!("该回 MeshInvite")
        };
        assert_eq!(v.code.len(), 6);
        let Response::Mesh(status) =
            mesh_call(Request::MeshStatus, &ctl, &secrets, &profiles, &no_network)
        else {
            panic!()
        };
        assert_eq!(status.invite, Some(v));
        let Response::Mesh(after) =
            mesh_call(Request::MeshInviteCancel, &ctl, &secrets, &profiles, &no_network)
        else {
            panic!()
        };
        assert_eq!(after.invite, None);
        recover(ctl.slot.lock()).as_ref().unwrap().link.stop();
    }

    /// 重启之后还是同一台电脑：端点由落盘的钥匙决定。
    #[test]
    fn a_restarted_daemon_keeps_its_endpoint() {
        let (t, socket, secrets) = home();
        std::fs::write(
            crate::config::config_path_for_socket(&socket),
            "[mesh]\nrelay = \"http://127.0.0.1:9\"\n",
        )
        .unwrap();
        secrets.lock().unwrap().set(RELAY_TOKEN_KEY, "t").unwrap();
        let a = start_mesh(&socket, &secrets, &t.path().join("profiles"), None, None).unwrap();
        let b = start_mesh(&socket, &secrets, &t.path().join("profiles"), None, None).unwrap();
        a.link.stop();
        b.link.stop();
        assert_eq!(
            a.mesh.lock().unwrap().endpoint(),
            b.mesh.lock().unwrap().endpoint()
        );
    }
}

// 只在 Unix 上跑：靠清屏转义切 BUSY/IDLE，Windows 的伪终端会重画屏幕，
// 时序不稳；排空本身的逻辑跟平台无关（`drain.rs` 的纯测试两边都跑）。
#[cfg(all(test, unix))]
mod drain_tests {
    use super::*;
    use crate::client::Client;
    use crate::drain::{Progress, NUDGE_TEXT};
    use crate::session::SessionState;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    /// 假的收尾：记一下被调了几次，不起 `__swap`、不退出进程。
    #[derive(Default)]
    struct Calls {
        swaps: AtomicUsize,
        exits: AtomicUsize,
        /// 为 true 时假的 `swap` 卡住不返回，好看清「正在落盘交接」那一段。
        hold_swap: AtomicBool,
        /// 最后一次 `swap` 拿到的 dct 路径。
        exe: Mutex<Option<PathBuf>>,
    }

    fn fake_hooks(lease: Duration, swap_ok: bool) -> (DrainHooks, Arc<Calls>) {
        let calls = Arc::new(Calls::default());
        let (c1, c2) = (calls.clone(), calls.clone());
        let hooks = DrainHooks {
            lease,
            tick: Duration::from_millis(50),
            linger: Duration::ZERO,
            swap: Box::new(move |_socket: &Path, exe: Option<&Path>| {
                *c1.exe.lock().unwrap() = exe.map(Path::to_path_buf);
                c1.swaps.fetch_add(1, Ordering::SeqCst);
                while c1.hold_swap.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                if swap_ok {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("起不来"))
                }
            }),
            exit: Box::new(move || {
                c2.exits.fetch_add(1, Ordering::SeqCst);
            }),
        };
        (hooks, calls)
    }

    /// 会按 id 接回的 agent：读一行输入就 BUSY、睡 1 秒、再 IDLE。
    fn idle_agent() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "drain-idle"
            command = ["/bin/sh", "-c", 'stty -icanon; printf "\033[2J\033[HIDLE"; while read l; do printf "\033[2J\033[HBUSY"; sleep 1; printf "\033[2J\033[HIDLE"; done', "sh"]
            is_agent = true
            busy_pattern = "BUSY"
            idle_pattern = "IDLE"
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap()
    }

    /// 一直忙的 agent：屏幕顶上永远是 BUSY，打进去的字原样回显。
    fn busy_agent() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "drain-busy"
            command = ["/bin/sh", "-c", 'stty -icanon; printf "\033[2J\033[HBUSY"; cat', "sh"]
            is_agent = true
            busy_pattern = "BUSY"
            idle_pattern = "IDLE"
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap()
    }

    /// 接不回对话的 agent：空闲时屏幕上写着上一句收到的话（`IDLE last=…`），
    /// 收到一句就忙一秒。
    fn logging_agent() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "drain-log"
            command = ["/bin/sh", "-c", 'stty -icanon; printf "\033[2J\033[HIDLE"; while read l; do printf "\033[2J\033[HBUSY"; sleep 1; printf "\033[2J\033[HIDLE last=%s" "$l"; done', "sh"]
            is_agent = true
            busy_pattern = "BUSY"
            idle_pattern = "IDLE"
            "#,
        ))
        .unwrap()
    }

    /// 同 `logging_agent`，但声明了按 id 接回（还有 `--continue`）。
    fn logging_agent_with_ids() -> Profile {
        Profile::from_toml(&crate::sys::testing::toml_with_sh(
            r#"
            name = "drain-log-id"
            command = ["/bin/sh", "-c", 'stty -icanon; printf "\033[2J\033[HIDLE"; while read l; do printf "\033[2J\033[HBUSY"; sleep 1; printf "\033[2J\033[HIDLE last=%s" "$l"; done', "sh"]
            is_agent = true
            busy_pattern = "BUSY"
            idle_pattern = "IDLE"
            resume_args = ["--continue"]
            session_id_args = ["--session-id", "{id}"]
            resume_id_args = ["--resume", "{id}"]
            "#,
        ))
        .unwrap()
    }

    fn git_dir(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.join("a.txt"), "x\n").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-qm", "init"]);
        dir
    }

    struct Rig {
        home: tempfile::TempDir,
        sock: PathBuf,
        mgr: Arc<SessionManager>,
        calls: Arc<Calls>,
    }

    fn rig(lease: Duration, swap_ok: bool) -> Rig {
        let home = tempfile::tempdir().unwrap();
        let sock = home.path().join("d.sock");
        let mgr = Arc::new(SessionManager::new());
        // 打字前要等的那几秒在这些测试里不是重点（`ready_for_keys` 自己有测试）。
        mgr.set_type_waits_for_test(Duration::ZERO, Duration::ZERO, Duration::ZERO);
        mgr.register_profile(idle_agent());
        mgr.register_profile(busy_agent());
        mgr.register_profile(logging_agent());
        mgr.register_profile(logging_agent_with_ids());
        let (hooks, calls) = fake_hooks(lease, swap_ok);
        let (s, m) = (sock.clone(), mgr.clone());
        std::thread::spawn(move || {
            let _ = run_with_hooks(&s, m, hooks);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while Client::connect(&sock).is_err() {
            assert!(Instant::now() < deadline, "后台没起来");
            std::thread::sleep(Duration::from_millis(20));
        }
        Rig {
            home,
            sock,
            mgr,
            calls,
        }
    }

    impl Rig {
        fn call(&self, req: Request) -> Response {
            Client::connect(&self.sock).unwrap().call(req).unwrap()
        }

        fn create(&self, profile: &str, name: &str) -> u32 {
            let dir = git_dir(self.home.path(), name);
            self.mgr.create(&dir, profile, None, &[]).unwrap()
        }

        fn wait_state(&self, id: u32, want: SessionState) {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let st = self.mgr.list().into_iter().find(|s| s.id == id).map(|s| s.state);
                if st == Some(want) {
                    return;
                }
                assert!(Instant::now() < deadline, "会话 {id} 停在 {st:?}，等的是 {want:?}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        /// 一直续租约地问进度，直到 `done`。
        fn poll_until_done(&self) -> Progress {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                match self.call(Request::DrainStatus { renew: true }) {
                    Response::DrainProgress {
                        progress,
                        done: true,
                        active: true,
                    } => return progress,
                    Response::DrainProgress { .. } => {}
                    other => panic!("答得不对：{other:?}"),
                }
                assert!(Instant::now() < deadline, "排空一直没结束");
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        fn last_sessions(&self) -> Vec<crate::last_sessions::RecordedSession> {
            crate::last_sessions::load(&crate::last_sessions::last_sessions_path_for_socket(
                &self.sock,
            ))
        }
    }

    fn not_running(r: Response) -> bool {
        matches!(r, Response::DrainProgress { progress, done: false, active: false } if progress.waiting.is_empty())
    }

    #[test]
    fn drain_with_all_idle_persists_ids_and_reports_done() {
        let r = rig(Duration::from_secs(10), true);
        let a = r.create("drain-idle", "a");
        let b = r.create("drain-idle", "b");
        // 各提交一句，对话 id 才会被记下来（没说过话的会话没有可接回的对话）。
        for id in [a, b] {
            r.mgr.send_input(id, "hi").unwrap();
            r.mgr.send_input(id, "").unwrap();
        }
        r.wait_state(a, SessionState::Idle);
        r.wait_state(b, SessionState::Idle);

        let resp = r.call(Request::Drain {
            wait_s: 5,
            nudge_wait_s: 2,
            initiator: None,
            now: false,
            exe: None,
        });
        assert!(
            matches!(resp, Response::DrainProgress { active: true, .. }),
            "全空闲时排空也在进行：{resp:?}"
        );
        r.poll_until_done();

        let recs = r.last_sessions();
        assert_eq!(recs.len(), 2, "{recs:?}");
        assert!(recs.iter().all(|s| s.conversation_id.is_some()), "{recs:?}");
        assert!(recs.iter().all(|s| !s.interrupted), "{recs:?}");
        // 能按 id 接回的会话不用写交接（`resumes_by_id` 接上了）。
        assert!(recs.iter().all(|s| s.handoff.is_none()), "{recs:?}");
        assert_eq!(r.calls.swaps.load(Ordering::SeqCst), 1);
        assert_eq!(r.calls.exits.load(Ordering::SeqCst), 1);
        // M4：退出之前会话已经一个个停掉了，不靠退出时的挂断信号。
        assert!(
            r.mgr.list().iter().all(|s| s.state == SessionState::Stopped),
            "{:?}",
            r.mgr.list()
        );
    }

    #[test]
    fn a_second_drain_reports_progress_instead_of_restarting() {
        let r = rig(Duration::from_secs(10), true);
        let id = r.create("drain-busy", "a");
        r.wait_state(id, SessionState::Working);
        let first = r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: None,
            now: false,
            exe: None,
        });
        let Response::DrainProgress { progress: p1, .. } = first else {
            panic!("{first:?}")
        };
        assert_eq!(p1.waiting, vec![id]);
        let again = r.call(Request::Drain {
            wait_s: 1,
            nudge_wait_s: 1,
            initiator: None,
            now: false,
            exe: None,
        });
        let Response::DrainProgress { progress: p2, .. } = again else {
            panic!("{again:?}")
        };
        assert_eq!(p2.waiting, vec![id]);
        assert!(p2.remaining_s > 30, "第二次 Drain 不该按新参数重新开始：{p2:?}");
        assert!(matches!(
            r.call(Request::DrainCancel),
            Response::DrainCancelled { .. }
        ));
    }

    #[test]
    fn drain_cancel_restores_normal_input() {
        let r = rig(Duration::from_secs(10), true);
        let id = r.create("drain-busy", "a");
        r.wait_state(id, SessionState::Working);
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: None,
            now: false,
            exe: None,
        });
        assert!(r.mgr.is_draining());
        assert!(matches!(
            r.call(Request::DrainCancel),
            Response::DrainCancelled { .. }
        ));
        assert!(!r.mgr.is_draining());
        assert!(not_running(r.call(Request::DrainStatus { renew: false })));
        assert_eq!(r.calls.swaps.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn drain_lease_expires_without_status_polls() {
        let r = rig(Duration::from_millis(200), true);
        let id = r.create("drain-busy", "a");
        r.wait_state(id, SessionState::Working);
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: None,
            now: false,
            exe: None,
        });
        assert!(r.mgr.is_draining());
        std::thread::sleep(Duration::from_millis(500));
        assert!(!r.mgr.is_draining(), "CLI 不来问了，排空该自己撤掉");
        assert!(not_running(r.call(Request::DrainStatus { renew: false })));
    }

    /// 界面画横幅时问的 `renew: false` 不算「CLI 还在」。
    #[test]
    fn status_polls_without_renew_do_not_extend_the_lease() {
        let r = rig(Duration::from_millis(200), true);
        let id = r.create("drain-busy", "a");
        r.wait_state(id, SessionState::Working);
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: None,
            now: false,
            exe: None,
        });
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            r.call(Request::DrainStatus { renew: false });
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!r.mgr.is_draining(), "renew:false 的轮询不该续租约");
    }

    #[test]
    fn status_polls_with_renew_keep_the_drain_alive() {
        let r = rig(Duration::from_millis(200), true);
        let id = r.create("drain-busy", "a");
        r.wait_state(id, SessionState::Working);
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: None,
            now: false,
            exe: None,
        });
        let until = Instant::now() + Duration::from_millis(600);
        while Instant::now() < until {
            r.call(Request::DrainStatus { renew: true });
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(r.mgr.is_draining(), "CLI 一直在问，排空不该被撤掉");
        r.call(Request::DrainCancel);
    }

    #[test]
    fn drain_nudges_busy_session_and_marks_it_interrupted() {
        let r = rig(Duration::from_secs(10), true);
        let id = r.create("drain-busy", "a");
        r.wait_state(id, SessionState::Working);
        r.call(Request::Drain {
            wait_s: 1,
            nudge_wait_s: 1,
            initiator: None,
            now: false,
            exe: None,
        });
        r.poll_until_done();

        let head: String = NUDGE_TEXT.chars().take(8).collect();
        assert!(
            r.mgr.screen_text_for_test(id).contains(&head),
            "屏幕上没出现催促的话：{}",
            r.mgr.screen_text_for_test(id)
        );
        let recs = r.last_sessions();
        assert_eq!(recs.len(), 1, "{recs:?}");
        assert!(recs[0].interrupted, "{recs:?}");

        // 落盘之后、退出之前，别的地方再落盘也不许把 `interrupted` 冲掉。
        let path = crate::last_sessions::last_sessions_path_for_socket(&r.sock);
        let before = std::fs::read_to_string(&path).unwrap();
        r.mgr.persist_last_sessions();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    /// 发起重启的那个会话不等、直接记成被打断。
    #[test]
    fn the_initiator_is_not_waited_for_and_is_interrupted() {
        let r = rig(Duration::from_secs(10), true);
        let id = r.create("drain-busy", "a");
        r.wait_state(id, SessionState::Working);
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: Some(id),
            now: false,
            exe: None,
        });
        r.poll_until_done();
        let recs = r.last_sessions();
        assert!(recs[0].interrupted, "{recs:?}");
        // I5：记下它就是发起者，重启后它收到「重启已经完成」而不是「继续」。
        assert!(recs[0].restart_initiator, "{recs:?}");
        assert!(
            !r.mgr.screen_text_for_test(id).contains(&NUDGE_TEXT.chars().take(8).collect::<String>()),
            "发起者不该被催"
        );
    }

    /// 起不了 `__swap`：宁可不重启，也不能把会话都杀了却起不来新的。
    #[test]
    fn a_failed_swap_cancels_the_drain_and_keeps_running() {
        let r = rig(Duration::from_secs(10), false);
        let id = r.create("drain-busy", "a");
        r.wait_state(id, SessionState::Working);
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: Some(id),
            now: false,
            exe: None,
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while r.calls.swaps.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "一直没去起 __swap");
            std::thread::sleep(Duration::from_millis(20));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while r.mgr.is_draining() {
            assert!(Instant::now() < deadline, "起不来之后该撤掉排空");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(r.calls.exits.load(Ordering::SeqCst), 0, "不许退出");
        assert!(not_running(r.call(Request::DrainStatus { renew: false })));

        // 清单不再冻着：照常落盘会把 `interrupted` 写回 false。
        r.mgr.persist_last_sessions();
        assert!(!r.last_sessions()[0].interrupted);
    }

    #[test]
    fn nothing_started_means_not_active() {
        let r = rig(Duration::from_secs(10), true);
        assert!(not_running(r.call(Request::DrainStatus { renew: false })));
        assert!(not_running(r.call(Request::DrainStatus { renew: true })));
    }

    /// 已经在落盘、交给小进程那一段：没有会话可等，但排空还在进行。
    #[test]
    fn the_finishing_window_is_still_active() {
        let r = rig(Duration::from_secs(10), true);
        r.calls.hold_swap.store(true, Ordering::SeqCst);
        let resp = r.call(Request::Drain {
            wait_s: 5,
            nudge_wait_s: 5,
            initiator: None,
            now: false,
            exe: None,
        });
        assert!(matches!(resp, Response::DrainProgress { active: true, .. }), "{resp:?}");
        let deadline = Instant::now() + Duration::from_secs(5);
        while r.calls.swaps.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "一直没去起 __swap");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mid = r.call(Request::DrainStatus { renew: true });
        assert!(
            matches!(&mid, Response::DrainProgress { active: true, done: false, progress } if progress.waiting.is_empty()),
            "{mid:?}"
        );
        // 这时候取消不了。
        assert!(matches!(
            r.call(Request::DrainCancel),
            Response::DrainProgress { active: true, .. }
        ));
        r.calls.hold_swap.store(false, Ordering::SeqCst);
        r.poll_until_done();
    }

    /// I4：在会话里敲的重启（带着发起者）不看租约——agent 跑命令有时限，CLI
    /// 被掐掉之后重启照样进行。
    #[test]
    fn a_drain_with_an_initiator_survives_the_cli_going_away() {
        let r = rig(Duration::from_millis(200), true);
        let me = r.create("drain-busy", "me");
        let other = r.create("drain-busy", "other");
        r.wait_state(other, SessionState::Working);
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: Some(me),
            now: false,
            exe: None,
        });
        std::thread::sleep(Duration::from_millis(700));
        assert!(r.mgr.is_draining(), "CLI 不来问了，但发起者在会话里：照样等");
        assert!(matches!(
            r.call(Request::DrainCancel),
            Response::DrainCancelled { .. }
        ));
    }

    /// I6：新后台用 CLI 带来的那个 dct 起。
    #[test]
    fn the_swap_uses_the_cli_binary() {
        let r = rig(Duration::from_secs(10), true);
        r.call(Request::Drain {
            wait_s: 5,
            nudge_wait_s: 5,
            initiator: None,
            now: false,
            exe: Some("/where/the/user/ran/dct".into()),
        });
        r.poll_until_done();
        assert_eq!(
            r.calls.exe.lock().unwrap().as_deref(),
            Some(Path::new("/where/the/user/ran/dct"))
        );
    }

    /// M1：请过写交接之后又取消了：回答里点名它，并且等它空下来告诉它
    /// 「不重启了，接着做」——不然它会一直停在那儿。
    #[test]
    fn cancel_after_a_handoff_request_tells_the_session_to_carry_on() {
        let r = rig(Duration::from_secs(10), true);
        let id = r.create("drain-log", "a");
        r.mgr.send_input(id, "hi").unwrap();
        r.mgr.send_input(id, "").unwrap();
        r.wait_state(id, SessionState::Idle);
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: None,
            now: false,
            exe: None,
        });
        // 等交接请求打进去（它会忙一秒再停下，屏幕上写着收到的那句）。
        let deadline = Instant::now() + Duration::from_secs(10);
        while !r.mgr.screen_text_for_test(id).contains("last=dct") {
            assert!(Instant::now() < deadline, "交接请求一直没打进去");
            r.call(Request::DrainStatus { renew: true });
            std::thread::sleep(Duration::from_millis(50));
        }
        let resp = r.call(Request::DrainCancel);
        assert!(
            matches!(&resp, Response::DrainCancelled { told } if told == &vec![id]),
            "{resp:?}"
        );
        let head: String = crate::drain::CANCEL_TEXT.chars().take(6).collect();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !r.mgr.screen_text_for_test(id).contains(&head) {
            assert!(
                Instant::now() < deadline,
                "取消之后没告诉它接着做：{}",
                r.mgr.screen_text_for_test(id)
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// M2：取消落在「状态机决定要打」和「真的打」之间，也不许再打进去：
    /// 打字前拿着锁再认一遍是不是还是这一场。
    #[test]
    fn nothing_is_typed_for_a_run_that_is_no_longer_current() {
        let r = rig(Duration::from_secs(10), true);
        // 一直忙、原样回显的会话：打进去什么屏幕上就有什么。
        let id = r.create("drain-busy", "busy");
        r.wait_state(id, SessionState::Working);
        let (hooks, _calls) = fake_hooks(Duration::from_secs(10), true);
        let ctl = Arc::new(DrainCtl::new(&r.sock, r.mgr.clone(), hooks));
        ctl.start(
            crate::drain::DrainConfig {
                wait: Duration::from_secs(60),
                nudge_wait: Duration::from_secs(60),
                now: false,
            },
            None,
            None,
        );
        // 这一场是第 1 场；第 0 场（已经被取消的那一场）想打的话一律作罢。
        ctl.type_for_run(0, id, "不该出现的话");
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !r.mgr.screen_text_for_test(id).contains("不该出现"),
            "{}",
            r.mgr.screen_text_for_test(id)
        );
        ctl.cancel();
    }

    /// I8：准备重启期间替会话存着的多电脑留言，最后一次落盘时一起记下来。
    #[test]
    fn held_messages_are_saved_with_the_final_state() {
        let r = rig(Duration::from_secs(10), true);
        let id = r.create("drain-idle", "a");
        r.wait_state(id, SessionState::Idle);
        let (hooks, calls) = fake_hooks(Duration::from_secs(10), true);
        let ctl = Arc::new(DrainCtl::new(&r.sock, r.mgr.clone(), hooks));
        ctl.set_held_source(Box::new(move || {
            std::collections::HashMap::from([(id, vec!["[来自 pc] 你好".to_string()])])
        }));
        ctl.start(crate::drain::DrainConfig::default(), None, None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while calls.exits.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "排空一直没结束");
            ctl.status(true);
            std::thread::sleep(Duration::from_millis(50));
        }
        let recs = r.last_sessions();
        assert_eq!(recs.len(), 1, "{recs:?}");
        assert_eq!(recs[0].held_messages, vec!["[来自 pc] 你好".to_string()]);
        assert_eq!(recs[0].id, Some(id));
    }

    /// I7：刚重启、还在接回会话的时候不接再一次重启（名册不全，落盘会丢会话）。
    #[test]
    fn a_drain_is_refused_while_sessions_are_being_restored() {
        let r = rig(Duration::from_secs(10), true);
        r.mgr.set_restoring(true);
        let resp = r.call(Request::Drain {
            wait_s: 5,
            nudge_wait_s: 5,
            initiator: None,
            now: false,
            exe: None,
        });
        assert!(
            matches!(resp, Response::Error(ErrorCode::StillRestoring)),
            "{resp:?}"
        );
        assert!(!r.mgr.is_draining());
    }

    /// 每次启动的后台开机号都不一样，同一个后台问几次都一样。
    #[test]
    fn instance_ids_tell_daemons_apart() {
        let a = rig(Duration::from_secs(10), true);
        let b = rig(Duration::from_secs(10), true);
        let id = |r: &Rig| match r.call(Request::Instance) {
            Response::Instance { id } => id,
            other => panic!("{other:?}"),
        };
        assert_eq!(id(&a), id(&a));
        assert_ne!(id(&a), id(&b));
    }

    /// I2：上次靠 `--continue` 接回来、没有 id 的会话 A，同目录里有带 id、用过
    /// 的兄弟 B：重启后 A 会从空白开始，所以准备重启时要请 A 写交接；B 不用。
    #[test]
    fn an_id_less_session_with_an_id_sibling_is_asked_for_a_handoff() {
        let r = rig(Duration::from_secs(10), true);
        let dir = git_dir(r.home.path(), "same");
        let a = r
            .mgr
            .create_resuming(&dir, "drain-log-id", None, &[], true, None, None)
            .unwrap();
        let b = r.mgr.create(&dir, "drain-log-id", None, &[]).unwrap();
        assert_eq!(r.mgr.conversation_of(a), None);
        for id in [a, b] {
            r.mgr.send_input(id, "hi").unwrap();
            r.mgr.send_input(id, "").unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(r.mgr.screen_text_for_test(a).contains("last=hi")
            && r.mgr.screen_text_for_test(b).contains("last=hi"))
        {
            assert!(Instant::now() < deadline, "两个会话都该先处理完 hi");
            std::thread::sleep(Duration::from_millis(50));
        }
        r.call(Request::Drain {
            wait_s: 60,
            nudge_wait_s: 60,
            initiator: None,
            now: false,
            exe: None,
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !r.mgr.screen_text_for_test(a).contains("last=dct") {
            assert!(Instant::now() < deadline, "A 该被请去写交接");
            r.call(Request::DrainStatus { renew: true });
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !r.mgr.screen_text_for_test(b).contains("last=dct"),
            "B 能按 id 接回，不用写交接"
        );
        r.call(Request::DrainCancel);
    }
}

#[cfg(test)]
mod keep_tests {
    use super::*;
    use crate::proto::{KeepEntryProblem, WarningCode};
    use crate::session::{Liveness, SessionState};
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;

    /// 临时家目录：socket、一个不算 agent 的测试 profile（`sleep`，不用 git 仓库）、
    /// 一个工作目录，`config.toml` 里一条 `[[keep]]` 指向它。
    struct Home {
        _t: tempfile::TempDir,
        socket: PathBuf,
        work: PathBuf,
    }

    fn home_with_keep() -> Home {
        let t = tempfile::tempdir().unwrap();
        let socket = t.path().join("daemon.sock");
        let profiles = profiles_dir_for_socket(&socket);
        std::fs::create_dir_all(&profiles).unwrap();
        std::fs::write(
            profiles.join("keepme.toml"),
            crate::sys::testing::toml_with_sh(
                r#"
                name = "keepme"
                command = ["/bin/sh", "-c", "sleep 1000", "sh"]
                is_agent = false
                "#,
            ),
        )
        .unwrap();
        let work = t.path().join("work");
        std::fs::create_dir(&work).unwrap();
        write_config(&socket, &work, "");
        Home {
            _t: t,
            socket,
            work,
        }
    }

    fn write_config(socket: &Path, work: &Path, extra: &str) {
        let dir = work.display().to_string().replace('\\', "\\\\");
        std::fs::write(
            crate::config::config_path_for_socket(socket),
            format!("[[keep]]\nname = \"常驻\"\nprofile = \"keepme\"\ndir = \"{dir}\"\n{extra}"),
        )
        .unwrap();
    }

    /// 手拨的钟：看守每问一次时间，就当过去了一整轮（5 秒）。真等 10 秒的退避
    /// 太慢；只把轮次缩短又会让「刚开就死」的窗口失真。
    fn fast_clock() -> KeepClock {
        let t0 = Instant::now();
        let n = AtomicU64::new(0);
        KeepClock {
            tick: Duration::from_millis(20),
            now: Box::new(move || t0 + KEEP_TICK * n.fetch_add(1, Ordering::SeqCst) as u32),
        }
    }

    struct Running {
        mgr: Arc<SessionManager>,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
            for s in self.mgr.list() {
                self.mgr.discard(s.id);
            }
        }
    }

    fn start(h: &Home, mgr: Arc<SessionManager>) -> Running {
        let secrets = Arc::new(Mutex::new(SecretStore::load(&secrets_path_for_socket(
            &h.socket,
        ))));
        let stop = Arc::new(AtomicBool::new(false));
        let handle =
            spawn_keep_watcher(&h.socket, mgr.clone(), secrets, fast_clock(), stop.clone());
        assert!(handle.is_some(), "看守线程没起来");
        Running { mgr, stop, handle }
    }

    fn kept(mgr: &SessionManager) -> Vec<crate::session::SessionInfo> {
        mgr.list()
            .into_iter()
            .filter(|s| s.tag == "常驻" && s.state != SessionState::Stopped)
            .collect()
    }

    fn wait_kept(mgr: &SessionManager, within: Duration) -> Option<crate::session::SessionInfo> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(s) = kept(mgr).into_iter().next() {
                return Some(s);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_kept_session_is_opened_and_comes_back_with_the_same_number_after_stop() {
        let h = home_with_keep();
        let r = start(&h, Arc::new(SessionManager::new()));
        let first = wait_kept(&r.mgr, Duration::from_secs(10)).expect("常驻会话没开起来");
        assert_eq!(first.profile, "keepme");
        assert_eq!(
            PathBuf::from(&first.dir).canonicalize().unwrap(),
            h.work.canonicalize().unwrap()
        );

        r.mgr.stop(first.id).unwrap();
        assert!(kept(&r.mgr).is_empty(), "停了就该从名册上没了");
        let back = wait_kept(&r.mgr, Duration::from_secs(10)).expect("停掉之后没再开回来");
        assert_eq!(back.id, first.id, "编号不变");
        // 重用的编号刚记进「最近结束」：问它时不能还说「已结束」
        assert_eq!(r.mgr.liveness(back.id), Liveness::Running);
        assert!(r.mgr.screen(back.id).is_ok(), "活着的会话被当成已结束了");
        assert_eq!(kept(&r.mgr).len(), 1, "只该有一个");
    }

    #[test]
    fn the_daemon_starts_the_watcher_on_its_own() {
        let h = home_with_keep();
        let mgr = Arc::new(SessionManager::new());
        let (s, m) = (h.socket.clone(), mgr.clone());
        std::thread::spawn(move || {
            let _ = run_with_manager(&s, m);
        });
        // 第一轮不等：后台一起来就开
        let got = wait_kept(&mgr, Duration::from_secs(10));
        // 后台线程收不掉：先删配置让它不再开，再收掉会话
        let _ = std::fs::remove_file(crate::config::config_path_for_socket(&h.socket));
        for s in mgr.list() {
            mgr.discard(s.id);
        }
        assert!(got.is_some(), "后台没开常驻会话");
    }

    #[test]
    fn nothing_is_opened_while_draining() {
        let h = home_with_keep();
        let mgr = Arc::new(SessionManager::new());
        mgr.set_draining(true);
        let r = start(&h, mgr);
        std::thread::sleep(Duration::from_millis(400));
        assert!(r.mgr.list().is_empty(), "准备重启时不该开会话");
        r.mgr.set_draining(false);
        assert!(wait_kept(&r.mgr, Duration::from_secs(10)).is_some());
    }

    /// 平稳重启后接回线程还在盯「按 id 接回的会不会马上退出」：这时它会拿掉
    /// 死格子、再开一个顶上。看守要是也在这个空当里开，就会有两个同名会话。
    #[test]
    fn nothing_is_opened_while_the_resume_watch_runs() {
        let h = home_with_keep();
        let mgr = Arc::new(SessionManager::new());
        mgr.set_resume_watching(true);
        let r = start(&h, mgr);
        std::thread::sleep(Duration::from_millis(400));
        assert!(r.mgr.list().is_empty(), "接回看守还在盯时不该开会话");
        r.mgr.set_resume_watching(false);
        assert!(wait_kept(&r.mgr, Duration::from_secs(10)).is_some());
    }

    /// 同一个问题来来去去（这里是坏配置修好又写坏），界面上的警告名单里
    /// 也只留一句，不越堆越多。
    #[test]
    fn a_warning_that_comes_back_is_not_listed_twice() {
        let h = home_with_keep();
        let r = start(&h, Arc::new(SessionManager::new()));
        for _ in 0..2 {
            write_config(&h.socket, &h.work, "[[keep]]\nname = \"坏的\"\n");
            std::thread::sleep(Duration::from_millis(300));
            write_config(&h.socket, &h.work, "");
            std::thread::sleep(Duration::from_millis(300));
        }
        assert_eq!(r.mgr.resume_skips().len(), 1, "{:?}", r.mgr.resume_skips());
    }

    #[test]
    fn nothing_is_opened_while_restoring() {
        let h = home_with_keep();
        write_config(&h.socket, &h.work, "[[keep]]\nname = \"坏的\"\n");
        let mgr = Arc::new(SessionManager::new());
        mgr.set_restoring(true);
        let r = start(&h, mgr);
        std::thread::sleep(Duration::from_millis(400));
        assert!(r.mgr.list().is_empty(), "接回上次的会话时不该开会话");
        // 接回线程收尾时整份覆盖警告：这时报了会被冲掉，以后又不再报
        assert!(r.mgr.resume_skips().is_empty(), "接回时也不报配置警告");
        r.mgr.set_restoring(false);
        assert!(wait_kept(&r.mgr, Duration::from_secs(10)).is_some());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(r.mgr.resume_skips().len(), 1, "接回完了再报");
    }

    #[test]
    fn a_broken_entry_is_reported_once_not_every_round() {
        let h = home_with_keep();
        write_config(&h.socket, &h.work, "[[keep]]\nname = \"坏的\"\n");
        let r = start(&h, Arc::new(SessionManager::new()));
        assert!(wait_kept(&r.mgr, Duration::from_secs(10)).is_some(), "好的那条照开");
        std::thread::sleep(Duration::from_millis(300));
        let bad = |m: &SessionManager| {
            m.resume_skips()
                .iter()
                .filter(|w| {
                    matches!(w, WarningCode::KeepEntryInvalid { index: 2, reason: KeepEntryProblem::MissingField(f) } if f == "profile")
                })
                .count()
        };
        assert_eq!(bad(&r.mgr), 1, "同一条坏配置只报一次");
    }
}
