use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dct::client::Client;
use dct::i18n::{text, Key, Lang};
use dct::proto::{daemon_status, socket_path, DaemonStatus};

const HELP: &str = "\
dct —— vibe coding 终端

用法：
  dct              打开会话看板（守护进程没在跑就自动拉起）
  dct ps           列出后台在跑的会话
  dct status       看 dct 在不在运行、有几个会话在忙；加 --json 给别的程序读
  dct quota        看各家额度用了多少、什么时候重置、查不到的是为什么；加 --json 给别的程序读
  dct stop <会话号> 停掉某个会话，可以给多个
  dct stop --all   停掉全部会话
  dct kill <会话号> 强制杀掉，不给它收尾的时间；可以给多个
  dct kill --all   强制杀掉全部会话
  dct prune        把已经停掉的会话从列表里清掉
  dct attach <会话号>
                   只打开这一个会话（VS Code 插件在终端标签里用）；F2 关闭。
                   不拉起守护进程，不回看板
  dct install <名字> 装一个 agent（claude / codex / qwen / opencode）。
                   缺 Node 运行时会自己补上一份，只给 dct 自己用
  dct install git  装一份便携 git（Windows）。dct 每轮对话前给项目拍快照
                   靠它，没有它撤销是死的；同样只给 dct 自己用
  dct restart      换掉在跑的守护进程：先等在忙的会话停下，重启后各自接回
                   原来的对话；Ctrl+C 取消。-y 免问，--now 不等，
                   --wait <分钟>（默认 15）、--nudge-wait <分钟>（默认 3）调等待；
                   后台空着就直接起一个新的。在会话里敲的（比如 agent 替你敲）
                   交给后台就返回，重启完会告诉那个会话
  dct restart --cancel
                   取消正在准备的重启（在哪个终端里敲都行）
  dct llm check    把配置里那条 LLM 连接真的跑一次，看通不通
  dct judge [文件] 给一道选择题（Jev 格式，文件或标准输入），输出每个选项的概率；
                   要先在 config.toml 写 [judge]。加 --probe 用固定题试后端通不通
  dct judge up | down | status [--json]
                   启动 / 停止 / 查看本机 judge 服务（Jeff）。怎么启动写在 config.toml 的 [judge.serve]；
                   down 只停 dct 自己起的那个进程。[judge.serve] autostart = true 时 dct answer 连不上会自动起一次
  dct answer --json 从标准输入读一道选择题（JSON：state、options、可选 allow / forbid / picture），
                   按 Jeff → 大模型 逐级答，写一行 JSON；要问用户时不弹，回 by=none、reason=needs_user。
                   用现有的 [judge] / [llm] 配置。危险闸：被选中的选项的字属于 dct-brain 的 content / critical / money 档
                   就不放行，回 by=none、reason=danger、gated={key,tier}（按规则，不看把握；allow 绕不过）。
                   [judge] gate_tiers 默认三档全拦，只有 content 能去掉。闸只认 dct-brain 的词表，不认识的词拦不住
  dct train record --json
                   从标准输入读一道别处答过的题（JSON），记成一行 v2 训练题到 ~/.dct/explore/answers.jsonl，
                   回 {\"recorded\":true,\"label\":…}
  dct campaign approve <名字> --param <平台>.<参数>=<值> ...
                   一个活动要发的文字，各平台一次批准（要在终端里本人点头）；
                   各平台文字和开头句不能相同。批过的存 ~/.dct/campaigns/
  dct do \"<目标>\" --platform <平台> --campaign <活动名> [--window <窗口号>] [--preview] [--json]
                   用批过的文字发到一个平台：有确认过的流程就照着重放；没有就摸索
                   （每次最终发布前先问你），写成草稿给你确认（要按指纹）。
                   开着好几个浏览器窗口时要 --window 指定；--json 一行一个事件
  dct login        多电脑：用 DC 账号登录；第一台电脑顺手建「我的电脑」组
  dct invite       老电脑上：出一个 6 位邀请码（10 分钟内有效，只能用一次）
  dct join <邀请码> [--name 电脑名]
                   新电脑上：用老电脑给的码加入（没登录会先自动登录）
  dct game play [--game candy-crush] [--steps 20] [--dry-run] [--auto-next] [--tries 5]
                   [--ask-model] [--ask-every-step] [--goal \"清掉冰块\"] [--goal-number 2]
                   让 dct 自己玩三消游戏（要先在 iPhone 镜像里打开一关；只支持 Mac）
  dct game ask-bench <记录文件>... [--limit 40]
                   拿以前记下的局面问大模型，看它比乱选强多少（不碰手机）
  dct game identify [--game candy-crush]
                   看看现在屏幕上是哪一类游戏（只在本机识别，不上传）
  dct game scene [--game 名字] [--steps 10] [--dry-run]
                   寻物游戏：让大模型看场景指一个位置，dct 检查后点（要最新版 dco；只支持 Mac）
  dct voice        点章鱼说一句话，dct 当成你亲手打的字送进最近用的会话（要 dco；只支持 Mac）
                   2 秒内说「取消」可以不发；要你批准的提示和单独的「好」不会送
  dct dco-rules    马上刷新一次 dc-vault 规矩总表要读的 ~/.dct/dco-rules.json
                   （守护进程启动时和 dco 换版本时会自己刷新）
  dct peers        看组里有哪些电脑、开着哪些会话
  dct send <电脑名>/<会话名> \"<内容>\"
                   给另一台电脑上的会话留一句话；会话名也可以写 #编号。
                   那边空着就马上敲进去，忙就排队
  dct task \"<要做的事>\" [-p 项目] [--on 电脑名] [--gpu] [--os macos|linux|windows] [--agent claude|codex]
                   dct 挑一台合适的电脑，新开一个会话去做；都在忙就排队
  dct task <电脑名>/<会话名> \"<要做的事>\" [--timeout 2h]
                   把一件事派给一个会话，跟到有结果为止：对方不在线就存着、上线再送，
                   做完结果自动送回来。没写正文就从标准输入读
  dct tasks        派出去的、收到的活，各做到哪一步
  dct task show <编号>    看一件活的全文和结果
  dct task stop <编号>    不用做了；为它新开的会话会停掉
  dct done <编号> \"<结果>\"           做完了，把结果交回去（在接活的会话里敲）
  dct done <编号> --failed \"<原因>\"  做不了
  dct peers remove <电脑名>           把一台电脑移出组
  dct peers rename <电脑名> <新名字>  给组里一台电脑改名（这台自己也行）
  dct board login|logout|status     看板（board.metaclue.net）：有人点名本机的会话就送进去
  dct board post <频道> [--reply-to 编号] [--mention 地址]... [正文]
                   替这个会话在看板上发一条；没写正文就从标准输入读
  dct daemon       只跑守护进程，不开界面
  dct gate         远程版那道门：守着一个端口，只放带对钥匙的人进去。
                   默认只绑环回，要给别的机器用得显式 --bind，
                   而且前面必须有 TLS——它自己不加密。`--link` 只印链接
  dct --version    看装的是哪一版
  dct --help       看这段

ps / status / quota / stop / kill / prune 都不会拉起守护进程：问「有没有东西在跑」不该把
「没有」变成「有」。restart 不在此列——它是一句祈使句，要的是「敲完之后
后台跑着新的」。
";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    match args.first().map(|s| s.as_str()) {
        None => run_ui(),
        // 第二个参数是 socket 路径，重启守护进程时由界面显式传进来
        // （见 `client::spawn_daemon`）。不传就还是从 HOME 推。
        // 平稳重启的最后一步，由旧后台起、脱离任何会话。不给用户敲，不进帮助。
        Some("__swap") => {
            let pid: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            let sock = args.get(2).map(PathBuf::from).unwrap_or_else(socket_path);
            let exe = std::env::current_exe()?;
            std::process::exit(
                match dct::client::swap_daemon(pid, &sock, &exe, Duration::from_secs(10)) {
                    Ok(()) => 0,
                    Err(_) => 1,
                },
            )
        }
        Some("daemon") => {
            let sock = args.get(1).map(PathBuf::from).unwrap_or_else(socket_path);
            dct::daemon::run(&sock)
        }
        // `gate` 也不连守护进程：它守的是一个 TCP 端口，读的是密钥仓里那把
        // 钥匙，跟有没有会话在跑无关。远程版（容器）里它由 entrypoint 起，
        // 跟 `dct daemon` 是同一层的两个进程。
        Some("gate") => std::process::exit(dct::gate::run_cli(&args[1..], cli_lang())),
        // ps / stop 走的是**已经在跑**的守护进程，连不上就如实说没有，
        // 绝不顺手拉起一个——见 `cli` 的模块注释。
        Some("ps") => dct::cli::run_ps(&socket_path(), cli_lang()),
        // status 同样只问不拉。不管对面是什么状态都退 0：它是给菜单栏轮询的，
        // 「没在运行」是答案不是错误；只有参数写错才退 2。
        Some("status") => {
            let json = match &args[1..] {
                [] => false,
                [f] if f == "--json" => true,
                _ => {
                    eprintln!("用法：dct status [--json]");
                    std::process::exit(2)
                }
            };
            dct::cli::run_status(&socket_path(), cli_lang(), json)
        }
        Some("quota") => {
            std::process::exit(dct::quota::cli::run(&socket_path(), cli_lang(), &args[1..]))
        }
        // claude 刷新底栏时跑的（见 `quota::hook`）。不给用户敲，不进帮助。
        Some("quota-hook") => std::process::exit(dct::quota::hook::run(&args[1..])),
        Some("stop") => {
            let target = dct::cli::parse_target_args(&args[1..], cli_lang(), "stop");
            let code = dct::cli::run_stop(&socket_path(), cli_lang(), target)?;
            // 停不成要让脚本看得出来。`dct stop 3 && 干别的` 这种写法很自然，
            // 而「3 号根本没停成」如果只体现在 stderr 上，后面那半句照样会跑。
            std::process::exit(code)
        }
        Some("attach") => {
            let id = match &args[1..] {
                [n] => n.parse::<u32>().ok(),
                _ => None,
            };
            let Some(id) = id else {
                eprintln!("用法：dct attach <会话号>");
                std::process::exit(2)
            };
            std::process::exit(run_attach(id)?)
        }
        Some("kill") => {
            let target = dct::cli::parse_target_args(&args[1..], cli_lang(), "kill");
            let code = dct::cli::run_kill(&socket_path(), cli_lang(), target)?;
            std::process::exit(code)
        }
        // prune 不接参数：它只对已经停了的会话下手，那批东西不可能被误伤。
        Some("prune") => dct::cli::run_prune(&socket_path(), cli_lang()),
        // `install` 也不连守护进程：它装的是磁盘上的东西，跟有没有会话
        // 在跑无关。界面开一个 shell 会话把这一行敲进去，学生因此看得见
        // 整个过程——那正是这条命令要给他的东西。
        Some("install") => match args.get(1) {
            Some(name) => std::process::exit(dct::cli::run_install(name, cli_lang())),
            None => {
                eprintln!("要装哪个？比如：dct install claude");
                std::process::exit(2)
            }
        },
        // restart 换掉的是**整个**守护进程，会先等会话停下再换，所以默认要问一句
        // （`-y` 免问）。后台空着的时候它不拦着，直接当「启动」办——理由在
        // `cli::run_restart` 上。
        Some("restart") => {
            let target = dct::cli::parse_restart_args(&args[1..], cli_lang());
            let exe = std::env::current_exe()?;
            match dct::cli::run_restart(&socket_path(), &exe, cli_lang(), target)? {
                dct::cli::Restarted::Exit(code) => std::process::exit(code),
                // 「起一个新的 dct」走的就是裸 `dct` 那条路：问要不要接回上次
                // 的会话、拉守护进程、进看板，一步不少。**不复制一份简化版**
                // ——那样迟早跟 `run_ui` 走散。
                //
                // 没有终端的时候（脚本、cron、CI）退回去只拉守护进程：TUI 在
                // 那种地方开不起来，而「后台跑起来」恰恰是脚本真正想要的那半。
                dct::cli::Restarted::StartFresh => {
                    if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                        run_ui()
                    } else {
                        start_daemon_headless(&exe)
                    }
                }
            }
        }
        // 玩三消游戏：连的是本机的 dco，不经守护进程。
        Some("game") => std::process::exit(dct::game::cli::run(&args[1..])),
        Some("judge") => std::process::exit(dct::judge::run_cli(&args[1..])),
        Some("answer") => std::process::exit(dct::answer::run_cli(&args[1..])),
        Some("train") => std::process::exit(dct::train_record::run_cli(&args[1..])),
        Some("campaign") => std::process::exit(dct::campaign::run_cli(&args[1..])),
        Some("do") => std::process::exit(dct::explore_cli::run(&args[1..])),
        // 语音中继：连本机 dco 听写，再通过守护进程的 socket 把话送进会话。
        Some("voice") => std::process::exit(dct::voice::run(&args[1..])),
        // 手动刷新规矩总表：直接跑本机的 dco，不经守护进程。
        Some("dco-rules") => std::process::exit(dct::dco_rules::run_cli(&args[1..])),
        Some("keys") => std::process::exit(dct::keys::run_cli(&args[1..])),
        Some("procedure") => std::process::exit(dct::procedures::run_cli(&args[1..])),
        // `llm check` 不连守护进程：它验的是 dct 自己直接打模型那条独立
        // 通路，跟会话、pty 都无关。
        Some("llm") if args.get(1).map(|s| s.as_str()) == Some("check") => {
            std::process::exit(dct::cli::llm_check(cli_lang()))
        }
        // 多电脑。真正的事都在守护进程里做，这里只把话说给人听。
        // 看板：登录、状态、替会话发帖。
        Some("board") => std::process::exit(dct::board::cli::run(&args[1..])),
        Some("login") | Some("invite") | Some("join") | Some("peers") | Some("send")
        | Some("task") | Some("tasks") | Some("done") => {
            std::process::exit(dct::mesh::cli::run(&args))
        }
        Some("--help") | Some("-h") => {
            println!("{HELP}");
            Ok(())
        }
        // 装好之后能问出「我装的是哪一版」，这是排查的第一句话。在这之前
        // 唯一的答案是去翻安装日志——而一条 `curl | sh` 装完就没有日志了。
        // 只印版本号一行，不印别的：这行会被人抄进聊天窗口发过来。
        Some("--version") | Some("-V") => {
            println!("dct {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => {
            eprintln!("不认识的命令：{other}\n\n{HELP}");
            std::process::exit(2);
        }
    }
}

/// `ps` / `stop` 用哪种语言。跟界面同一条路：设置里选过的优先，没选过看
/// 环境变量。这两条命令印的是给人看的话（状态词、「要停哪个」），跟界面
/// 说两种语言会很怪。
fn cli_lang() -> dct::i18n::Lang {
    let settings = dct::settings::settings_path_for_socket(&socket_path());
    dct::i18n::resolve(dct::settings::load_lang(&settings), &|k| {
        std::env::var(k).ok()
    })
}

/// `dct attach <会话号>`：只为这一个会话开界面（VS Code 插件的终端标签就是它）。
///
/// 跟 `run_ui` 不同，这里**只问不拉、也不问**：守护进程没在跑、版本对不上、
/// 会话不存在，都印一句话退 1。开它的是插件，插件自己有「启动 / 重启」的入口，
/// 而且重启会断掉所有会话，不能在一个终端标签里顺手按一下 y 就做了。
fn run_attach(id: u32) -> Result<i32> {
    let sock = socket_path();
    let lang = cli_lang();
    let zh = matches!(lang, Lang::Zh);
    let Ok(mut client) = Client::connect(&sock) else {
        eprintln!("{}", text(Key::NoDaemonRunning, lang));
        return Ok(1);
    };
    if daemon_status(client.protocol()) == DaemonStatus::Stale {
        eprintln!(
            "{}",
            if zh {
                "在跑的 dct 守护进程是旧版本，先重启它（dct restart）。"
            } else {
                "The running dct daemon is an older version. Restart it first (dct restart)."
            }
        );
        return Ok(1);
    }
    let local = match client.call(dct::proto::Request::List)? {
        dct::proto::Response::Sessions(v) => v.iter().any(|s| s.id == id && s.machine.is_none()),
        other => anyhow::bail!("守护进程答非所问：{other:?}"),
    };
    if !local {
        eprintln!(
            "{}",
            if zh { format!("本机没有 {id} 号会话。") } else { format!("There is no session {id} on this computer.") }
        );
        return Ok(1);
    }
    let mode = dct::ui::ViewMode::Grid;
    dct::ui::run(client, std::env::current_dir()?, lang, sock, mode, Some(id))?;
    Ok(0)
}

fn run_ui() -> Result<()> {
    let sock = socket_path();
    let exe = std::env::current_exe()?;

    // 语言在这里定一次：main 是唯一同时知道 socket 路径（设置文件在它旁边）
    // 和真实环境变量的地方。定完交给 ui::run，界面自己不再去猜。
    let settings = dct::settings::settings_path_for_socket(&sock);
    let lang = dct::i18n::resolve(dct::settings::load_lang(&settings), &|k| {
        std::env::var(k).ok()
    });

    // 下面两句问答都用 `read_line`，而它要求终端处于行输入模式。上一个 dct
    // 如果是被硬杀掉的（任务管理器、`kill -9`、崩溃），终端会停在 raw mode
    // 里——那时候按 `y` 不回显、回车发的是 `\r`，`read_line` 等一个永远不来
    // 的换行，用户看到的是「问了我却不理我」。先把模式摆正，见 `sys::term`。
    dct::sys::term::ensure_line_mode();

    if Client::connect(&sock).is_err() {
        // 真的要拉起一个全新的守护进程之前问一次：上次它带着这些会话被
        // 关掉过，要不要把它们接回来。放在这里而不是让守护进程自己问——
        // 守护进程一旦真的被 `spawn_daemon` 拉起来，stdin/stdout/stderr
        // 全被接到 `/dev/null`（见 `spawn_daemon` 的注释：它要跟 TUI 共用
        // 同一个终端，任何一行输出都会糊到界面上），那时候已经没有终端
        // 可以问了。
        offer_to_resume_last_sessions(&sock, lang);

        dct::client::spawn_daemon(&exe, &sock).context("拉起守护进程失败")?;

        for _ in 0..50 {
            if Client::connect(&sock).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    let mut client =
        Client::connect(&sock).with_context(|| format!("连不上守护进程：{}", sock.display()))?;

    // 界面和守护进程是分开升级的。守护进程一活就是好几天（它活得久正是这个
    // 产品存在的理由），所以「新界面碰上旧守护进程」不是意外，是常态——而
    // 现场表现是按 n 弹一句「拿不到 agent 列表」，一个既不说明原因、也不
    // 告诉用户怎么办的死胡同。趁还没进界面，在这里问清楚。
    //
    // **`offer_to_resume_last_sessions` 故意不摆在这条分支上。** 它只在
    // 上面「压根没有守护进程在跑」那条分支问过一次——旧守护进程重启这条
    // 路，用户在 `offer_to_restart_stale_daemon` 里已经被明确告知「重启
    // 会断掉正在跑的会话」并且亲口按了 `y` 同意，那本身就是一次对「这些
    // 会话要断了」的知情同意，重启完了之后没道理再让他确认第二遍要不要
    // 接回来——`restart_daemon` 杀旧进程之前，daemon 一直在跑，`create`/
    // `stop`/`kill`/`prune` 早把 `last-sessions.toml` 维护得很新，新起来
    // 的那个守护进程原样按「有清单就恢复」的默认流程接回去就是了，不需要
    // 再问一遍。
    if daemon_status(client.protocol()) == DaemonStatus::Stale {
        client = offer_to_restart_stale_daemon(client, &sock, &exe, lang)?;
    }

    // 新装默认九宫格：列表在宽屏上是一屏留白，而九宫格直接给出每个
    // 会话在干什么——后者才是「一屏管好几个 agent」这件事的样子。
    let mode = dct::settings::load_view_mode(&settings).unwrap_or(dct::ui::ViewMode::Grid);
    dct::ui::run(client, std::env::current_dir()?, lang, sock.clone(), mode, None)
}

/// 没有终端时 `dct restart` 走的那半条路：只把守护进程拉起来，不开界面。
///
/// 脚本里敲 `dct restart` 要的是「后台跑着新的」，而 TUI 在没有终端的地方
/// 开不起来。这里也不问「要不要接回上次的会话」——没人在场，`run_ui` 里那
/// 句问话同样会被跳过，守护进程照它自己的默认流程去读那份清单。
fn start_daemon_headless(exe: &Path) -> Result<()> {
    let sock = socket_path();
    let lang = cli_lang();
    if dct::client::spawn_daemon(exe, &sock).is_err() {
        eprintln!("{}", text(Key::RestartStartFailed, lang));
        std::process::exit(1);
    }
    for _ in 0..50 {
        if Client::connect(&sock).is_ok() {
            println!("{}", text(Key::RestartStartedDaemonOnly, lang));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    eprintln!("{}", text(Key::RestartStartFailed, lang));
    std::process::exit(1);
}

/// 这次要拉起的是一个全新的守护进程（`Client::connect` 刚判定连不上），
/// 而上次关掉的那个守护进程可能还留着一份 `last-sessions.toml`。进界面
/// 之前问一次：接回来，还是从空白看板开始。
///
/// **只在这里问，不在守护进程里问**——见调用点的注释。
///
/// 用户按 Enter（或者答案不是 `y`）：清单要清空，`daemon::run_with_manager`
/// 稍后读到的就是一份空清单，什么都不会恢复——这正是「拒绝恢复要清掉
/// 记录」这条规矩落地的地方。按 `y`：清单原样留着不动，交给守护进程
/// 启动时自己去读、自己去按 `(dir, profile)` 分组决定谁真的带上恢复参数
/// （`daemon::restore_last_sessions` / `last_sessions::continue_flags`）——
/// 这里不重复算一遍分组，只是为了把状态词（继续/新开）显示给用户看。
///
/// 读不到 stdin（没有终端、被脚本调用……）**什么都不做**：不清空、也不
/// 假装用户回答了什么。这份清单本来就没有过期这回事（见 `last_sessions`
/// 模块的文档），保持原样比乱猜一个答案更安全。
fn offer_to_resume_last_sessions(sock: &Path, lang: Lang) {
    let path = dct::last_sessions::last_sessions_path_for_socket(sock);
    let records = dct::last_sessions::load(&path);
    if records.is_empty() {
        return;
    }

    let profiles_dir = dct::profile::profiles_dir_for_socket(sock);
    let (all, _) = dct::profile::all_profiles(&profiles_dir);
    let resume_flags = dct::last_sessions::continue_flags(&records, &all);

    println!("{}", text(Key::ResumeSessionsExplain, lang));
    for (rec, &resume) in records.iter().zip(resume_flags.iter()) {
        let label = all
            .iter()
            .find(|p| p.name == rec.profile)
            .map(|p| p.display_label(lang))
            .unwrap_or_else(|| rec.profile.clone());
        let marker = text(
            // 按对话 id 接回的也算「继续」——跟 `continue_flags` 同一条判定。
            if resume || dct::last_sessions::will_resume_by_id(rec, &all) {
                Key::ResumeSessionsWillContinue
            } else {
                Key::ResumeSessionsWillStartFresh
            },
            lang,
        );
        let name = if rec.tag.is_empty() {
            rec.dir.display().to_string()
        } else {
            format!("{}  ({})", rec.tag, rec.dir.display())
        };
        println!("  {label}  {name}  [{marker}]");
    }
    print!("{} ", text(Key::ResumeSessionsAsk, lang));
    let _ = std::io::stdout().flush();

    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return;
    }
    if !answer.trim().eq_ignore_ascii_case("y") {
        // 拒绝恢复：清单要清空，不是留着等下次再问。落盘失败就算了——
        // 最坏的结果是下次又问一遍同样的问题，不影响这次已经决定
        // 「从空白看板开始」这件事。
        let _ = dct::last_sessions::clear(&path);
    }
}

/// 撞上旧守护进程时，进界面之前先跟用户说清楚。
///
/// 为什么问而不是直接换掉：重启会杀光所有正在跑的会话（pty 就在守护进程里），
/// 而「关掉窗口不影响会话」是这个产品的立身之本。擅自替用户做这个决定，比
/// 让他带着一个功能不全的旧守护进程接着用更糟。
///
/// 为什么在进 TUI 之前问：这时候还是一个普通终端，一句话一个回车就够了；
/// 进了界面之后同样的事要长成一个模态框、一套按键、一条恢复路径。
///
/// 用户说不，就照原样进去——他知道自己在用什么了，这是他的选择。
fn offer_to_restart_stale_daemon(
    client: Client,
    sock: &Path,
    exe: &Path,
    lang: Lang,
) -> Result<Client> {
    println!("{}\n", text(Key::StaleDaemonExplain, lang));
    print!("{} ", text(Key::StaleDaemonAsk, lang));
    let _ = std::io::stdout().flush();

    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return Ok(client);
    }
    if !answer.trim().eq_ignore_ascii_case("y") {
        return Ok(client);
    }

    println!("{}", text(Key::StaleDaemonRestarting, lang));
    // 先把手里这条连接丢掉：它连着的是马上要被杀掉的那个进程。
    drop(client);

    match dct::client::restart_daemon(sock, exe) {
        Ok(()) => Client::connect(sock).context("重启之后连不上守护进程"),
        Err(_) => {
            // 没换成也得让他进得去——旧的还在跑，功能不全但会话都还在。
            // 唯一不能接受的结果是把人挡在门外。
            println!("{}", text(Key::StaleDaemonRestartFailed, lang));
            Client::connect(sock).context("连不上守护进程")
        }
    }
}
