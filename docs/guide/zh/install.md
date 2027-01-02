# 装上它

[← 回到首页](../../../README.zh-CN.md)

**macOS · Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/gaolei8888/dc-terminal/main/scripts/install.sh | sh
```

**Windows** —— 原生，不用 WSL。在 PowerShell 里：

```
irm https://raw.githubusercontent.com/gaolei8888/dc-terminal/main/scripts/install.ps1 | iex
```

这条命令认 Windows 10 和 11，它们自带的 PowerShell 就够用。更老的系统（Win7、
Win8.1）上，安装脚本会先说一句人话再停下，而不是装到一半糊你一屏红字。

装下来的是一个几 MB 的可执行文件。**不需要 Rust，不需要编译器，不需要等编译。**
装完新开一个终端窗口，进到任何一个文件夹里敲 `dct`。

`dct` 每轮对话前会给你的项目拍一张隐藏快照，那是靠 `git` 做的——没有它，撤销就是死的，
而撤销正是 `dct` 敢让 agent 关掉所有权限确认的全部理由。所以 Windows 上如果这台电脑
还没有 git，安装脚本会顺手装一份便携版（45 MB，解压即用，整个躺在 `dct` 自己的目录
下面，不写注册表也不碰系统里已有的东西）。macOS 和 Linux 上 git 通常已经有了，
真没有的话脚本会告诉你该敲哪一条命令。

<details>
<summary>这台电脑够不够</summary>

<br>

**推荐**——统一发机器就按这一列，「十一个 agent，一个入口」那件事真按十个开：

| | |
|---|---|
| 系统 | Windows 11 / macOS 14 / Ubuntu 24.04 |
| CPU | 8 核 |
| 内存 | **16 GB** |
| 磁盘 | SSD，空出 20 GB |

**最低**——这是「跑得起来」的下限，**不是给训练营的建议**：同时开两三个
agent 就满了，第四个开始换页。

| | |
|---|---|
| 系统 | Windows 10 1809（内部版本 17763）/ macOS 12 / Ubuntu 22.04 |
| CPU | 双核，x86_64 或 Apple Silicon（Linux 上 ARM64 也行） |
| 内存 | **8 GB** |
| 磁盘 | 空出 5 GB |

内存那一栏是**实测的，不是估的**。本机同时开五个 claude 会话时：每个
`claude.exe` 常驻 250~400 MB（均值 301 MB），守护进程自己 23 MB，每个会话另有
一个十来 MB 的壳进程。算下来 **一个 agent 约 320 MB**。8 GB 的机器扣掉系统和
浏览器，两三个是老实数字；看板上摆满得有 16 GB。

**CPU 不是瓶颈，别照着它买机器。** dct 自己几乎不耗 CPU，agent 大半时间在等
接口回话。真正吃 CPU 的是 agent 让你跑的那些编译和测试——所以核数该按「你这个
项目编译要多久」来定，跟开几个 agent 关系不大。

磁盘的大头也不是 dct（可执行文件 5.5 MB），是它下面那一层。实测这台机器：
Node 运行时 95 MB，`claude` 那个 npm 包自己 416 MB，Windows 上没有 git 的话再加
一份 45 MB 的便携版。装完约 600 MB，剩下的留给项目、git 快照和对话记录——
后者是会长的，本机 `~/.claude` 用一周涨到 185 MB。

**下面几条是硬的，不是「建议」：**

- **Windows 10 1809（内部版本 17763）起。** dct 的伪终端走 ConPTY，那是 1809
  才有的系统 API，代码里没有退回 winpty 的路。而**安装脚本现在只查 PowerShell
  版本**（要 5.0 以上），所以 1607、1703 那种老 Win10 装得上、起不来。买之前
  先 `winver` 看一眼内部版本号。
- **只有 64 位。** 发布的包是 x86_64、Apple Silicon 和 Linux ARM64，没有 32 位。
- **Windows on ARM 没有原生包**（Surface Pro X 这类）。走系统的 x64 兼容层
  理论上能跑，没测过，别拿它当教室的统一机型。
- **Linux 发 x86_64 和 ARM64，glibc 要 2.35 以上**——包是在 Ubuntu 22.04 上编的。
  Ubuntu 20.04 起不来，报的还是一句跟 dct 毫无关系的动态链接错误。32 位的 ARM
  仍然没有现成的包。
- **macOS 更老的没测过。** Apple Silicon 天然是 11 起；Intel 那份是在 macOS 15
  的 SDK 上交叉编出来的，构建里没有钉最低版本，所以 12 以下算未知，不算「不行」。
- **git 是必需的，不是可选的。** 每轮对话前的快照靠它，而撤销正是 dct 敢让
  agent 关掉权限确认的全部理由。

**跑模型的那台不算在这张表里。** 上面说的是「开着 dct 指挥 agent」的机器。
模型在网关那头，学生这台**不需要显卡**。

</details>

<details>
<summary>教室的网连不上 GitHub 怎么办</summary>

<br>

把 release 里那几个包和 `SHA256SUMS` 原样放到任何一个学生下得到的地方，然后告诉他们
先设一个环境变量。**学生那条安装命令一个字都不用改**，校验和照样会验。

```sh
export DCT_RELEASE_BASE=https://你的地址
curl -fsSL https://你的地址/install.sh | sh
```

```
$env:DCT_RELEASE_BASE = 'https://你的地址'
irm https://你的地址/install.ps1 | iex
```

**建这个镜像用 `scripts/mirror-sync.sh`**，别手抄：

```sh
./scripts/mirror-sync.sh --out ./mirror     # 拉 latest，验一遍，摆好
./scripts/mirror-sync.sh --tag v0.2.14      # 要某个具体版本
```

它把四个平台包、`SHA256SUMS`、外加 `install.sh` / `install.ps1` 放进同一个目录。
`install.sh` 自己也必须在镜像里——学生连 `raw.githubusercontent.com` 都连不上，
不然第一条命令就卡在那儿了。

校验和在镜像端**也验一遍**，对不上就拒绝上线。学生那端当然也验，但那道检查发生在
几十台机器上、在课堂中间、在你没法调试的时候；镜像端多验这一遍，是把同一个错误提前
到一台机器、一个人、一个能重跑的时刻。

发新版就把同一条命令再跑一遍、把目录再传一次。**产物名字里不带版本号**是 release.yml
特意的设计，所以「发新版」在镜像端等于「覆盖同名文件」，学生那条命令永远不变。

<br>

**放哪儿？** 任何一个能 HTTP GET 到的静态目录都行——对象存储、学校自己的 nginx、
甚至一个 Gitee 仓库。`install.sh` 对下载源没有任何 GitHub 特有的假设，它拼的就是
`$base/<文件名>` 和 `$base/SHA256SUMS`，两个 `curl`。

用 Gitee 的话，**走 raw 路径，不要走「发行版」**：

```sh
export DCT_RELEASE_BASE=https://gitee.com/<你>/<仓库>/raw/main/dist
curl -fsSL https://gitee.com/<你>/<仓库>/raw/main/dist/install.sh | sh
```

Gitee 的发行版附件地址绑定具体 tag，**没有 `latest` 的等价物**（`/releases/latest/download/<名字>`
在 Gitee 上返回的是通用 API 的 JSON 404，根本没这条路由），而整套设计的立足点正是
「固定名字 + latest」。raw 路径没这个问题：它就是一个普通的静态目录。

Windows 上那份便携 git 也一样，用 `DCT_MINGIT_URL` 换地址。

装完之后还有一次下载：`dct` 给自己准备 Node 运行时的时候。那两样国内本来就有现成的
镜像，路径结构跟官方一模一样，所以只要设这两个环境变量：

```sh
export DCT_NODE_BASE=https://npmmirror.com/mirrors/node
export DCT_NPM_REGISTRY=https://registry.npmmirror.com
```

分成两个变量而不是一个「中国模式」开关，是因为它们会分别失效——镜像站可能只镜像了
其中一样，那时候你要能只换一半。真下不到的时候，`dct` 会把这两行原样印在屏幕上。

</details>

<details>
<summary>装到别处、装旧的、以及别拿 <code>cp</code> 覆盖安装</summary>

<br>

Unix 上默认装进 `~/.local/bin`，`--dir` 或者 `DCT_INSTALL_DIR` 换地方；
Windows 上默认是 `%LOCALAPPDATA%\Programs\dct`，换用 `-InstallDir`。
`--build` / `-Build` 是不下现成的、从源码编译（要在 clone 好的仓库里）；
`-NoPath`、`-NoGit` 分别是不动 PATH、不自动装那份便携 git。

**别自己拿 `cp` 往装好的那个文件上覆盖。** macOS 上，守护进程还在执行这个文件的时候
原地覆盖它，内核手里那份代码签名就此对不上，下次敲 `dct` 会在 exec 阶段被杀掉，终端里
只留一行 `zsh: killed`——而 `codesign -v` 还会说签名没问题，因为磁盘上那份确实没问题。
安装脚本是先写新文件再 rename 覆盖，新二进制永远落在一个新 inode 上。Windows 上是同一件事
的另一个形状：那儿不让你写一个正在执行的映像，所以脚本先把老的改名挪开，再把新的搬进来。

装完敲 `dct --version` 能看到装的是哪一版。

</details>

<details>
<summary>Windows 工具链（只有从源码编译才需要）</summary>

<br>

走上面那条命令的话这一段可以整段跳过——预编译包不需要任何工具链。

真要自己编：

```
winget install --id Rustlang.Rustup -e
winget install --id BrechtSanders.WinLibs.POSIX.UCRT -e
rustup default stable-x86_64-pc-windows-gnu
git clone https://github.com/gaolei8888/dc-terminal
cd dc-terminal
scripts\install.cmd -Build
```

**不需要 Visual Studio Build Tools。** WinLibs 是一份解压即用的 mingw，装在用户目录里，
没有几个 GB 也不用管理员。rustup 自带的那份 mingw 唯独少一个 `as.exe`，而 `dlltool` 给
`windows-sys` 这类 crate 生成 import 库时要调它；缺了它编译会停在 `dlltool.exe: CreateProcess`
上——那句话跟真实原因对不上号。安装脚本在动手编译之前就会检查这一条，缺什么直接说。

已经有 MSVC Build Tools 的话，`rustup default stable-x86_64-pc-windows-msvc` 也行，
那条路不需要 `as`。两条路都一样：依赖树里没有任何 C 要编——Windows 上 TLS 走系统自带的
schannel，而不是 `rustls`，后者拖着 `ring`，`ring` 要 `lib.exe`。上面那套工具链自始至终
只在汇编和链接 Rust 自己。发布用的包走的是 msvc 那条路。

`scripts\install.cmd` 那个 `.cmd` 存在的唯一理由，是别让 PowerShell 默认的执行策略用
一句跟 `dct` 毫无关系的报错把安装挡在门外；顺带它还负责按 UTF-8 把 `install.ps1` 读进来，
因为那个文件为了能被 `irm | iex` 吃下去不能带 BOM。不想走 `.cmd` 那层就直接用
`scripts\install.ps1`。

想用 WSL 也行：在发行版里跑 `scripts/install.sh`，跟 Linux 上是同一套；全新的 Ubuntu
先跑一次 `scripts/install-wsl-deps.sh`，把 `cc`、`git`、Rust 补上——那些 `install.sh`
自己不装。

</details>

<details>
<summary>从源码构建，以及跑测试</summary>

<br>

```sh
cargo build --release
./target/release/dct
```

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -- --test-threads=1
cargo fmt --check
cargo clippy --all-targets
```

测试会真的建 git 仓库、真的起子进程、真的绑 socket，所以一个一个跑更稳。没有一个测试碰网络，
也没有一个测试碰你真实的 `~/.dct`，所有数据文件的路径都是从 socket 路径推出来的，
而测试把它指向临时目录。

重新编译过 `dct` 之后，如果旧编译版本的守护进程还在跑，下次启动会发现这一点，跟你说清楚
重启会让正在跑的会话全部结束（文件改动都还在，只是 agent 得重新开），问过你才动手。
答 y 就换掉旧的重连上去；直接回车就还用旧的接着跑。

想主动换、又不想开界面，敲 `dct restart`——版本号没变（同一个 commit 改个字符串
又编了一遍）的时候没人会发现旧的在跑，这条命令就是为那种情况准备的。跟上面那句问话
不一样，它不会把干到一半的会话掐断：先等它们干完，换好以后再把它们接回来（见
[重启不丢活](sessions.md#重启不丢活)）。本来没东西在跑的话没有旧的要换、也就没什么要问，它直接
给你起一个新的——开看板；在脚本里（没有终端）就只把后台服务拉起来。

</details>
