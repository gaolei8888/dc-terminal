<div align="center">

# dct

### Stop babysitting your agents.

A coding agent needs you sitting there because every few minutes it stops to ask
"is this okay?". dct answers all of those yes — **and can afford to, because it
takes a hidden snapshot of your project before every single turn.** If one makes
a mess, `u` puts it back.

With nobody to babysit, one person can run several at once: a board, a nine-up
grid, one glance to see who's working and who's stuck. Close the terminal and
they keep going. Leave the house and check them from your phone. Teaching a class,
hand out one link and a roomful of people watch — read-only.

![Rust 1.80+](https://img.shields.io/badge/rust-1.80%2B-b7410e?style=flat-square)
![macOS · Linux · Windows](https://img.shields.io/badge/macOS%20·%20Linux%20·%20Windows-005f87?style=flat-square)
![version 0.2.26](https://img.shields.io/badge/version-0.2.26-444?style=flat-square)

[中文](README.zh-CN.md) · design notes in [`docs/superpowers/specs/`](docs/superpowers/specs/)

New session working on this repo? Read [`docs/HANDOFF.md`](docs/HANDOFF.md) first.

</div>

```
dct sessions────────────────────────────────────────────────────────
  ┃ 1 ▾ ai-mania          ~/work            claude×1
▶ ┃    3  idle    rewrite the cra…
    2 ▾ dc-terminal       ~/work/dc         claude×1 codex×1
       1  working fix the login b…
       2  idle    port the picker…

────────────────────────────────────────────────────────────────────
q quit         ai-mania         Enter open  n new  Tab project  ? …
```

Grouped by project. The bar down the left marks where you are — that's the
project `n` opens in.

---

## What's new

- **[Telegram tells you when it's done](#telegram-tells-you-when-its-done).** A
  session that stops, fails or dies sends you a message; reply to it and your
  words go into that session.
- **[Sessions come back after a restart](#sessions-outlive-the-terminal).** When
  the background service starts over, dct offers to bring back what was running,
  and agents that can resume carry on the same conversation.
- **[A failure, in one sentence](#a-failure-in-one-sentence).** With `[llm]`
  set, a failed session's bottom bar says what went wrong in plain words.
  `dct llm check` tests that connection.
- **[A project picker you can search](#picking-a-project).** Type to filter,
  browse folders with a row that goes up a level, make a new project or paste a
  path.
- **[No more "press `g`"](#it-never-asks-is-this-okay).** A folder that isn't a
  git repository becomes one by itself, and a machine without git is offered it.
- **[Several computers](#several-computers).** Agents on different machines
  leave each other messages; the relay can't read them. One computer's board can
  also [control](#remote-control) the sessions on another.
- **[Publish a live session to a fixed address](#live-to-a-room).** `p` in the
  live panel puts it on the relay's public list.
- **[dct in a browser](#dct-in-a-browser),** for machines that can't install
  anything: a container, a link instead of a password, an upload panel, and a
  classroom console.
- **[Post to a social platform (Mac, early)](#post-to-a-social-platform-mac-early).**
  `dct do` posts an approved text through dco: it replays a procedure you
  confirmed, or works the page out step by step and writes one for you to
  confirm. Not tried on a real screen yet.
- **[Every command on one list](#commands).**
- The running version is on the board's title line and on the settings page.

---

## What this adds over an agent in tmux

Keeping a process alive is something `tmux` already does, and dct is no better
at it. The difference is the other four things:

**It never asks permission, because it can undo.** A hidden git snapshot before
every turn, `u` to go back one, `d` to see which files a session actually
touched. **Without that the other three don't matter** — you'd still be sitting
there clicking "allow", and running several agents would only make you busier.

**State is read, not guessed.** Every 200ms dct reads each session's screen and
works out what it's doing: working, asking you, idle, stopped,
failed. Nine agents on one
board, and you can tell which is stuck without opening any of them. When it
can't tell, it prints "—" instead of guessing — `shell` sessions used to get
guessed as "working".

**Sessions belong to the daemon, not the terminal.** Close the terminal, drop
the SSH connection, shut the lid: they keep running, and typing `dct` puts you
back exactly where you left.

**Ten agents, one installer.** `dct install claude` brings the Node it needs
with it, and keys all live in `~/.dct/secrets.toml` — no remembering what each
vendor calls its environment variable.

What it costs is in [Things that will annoy
you](#things-that-will-annoy-you) — **read that before you decide**, especially
what "accepts every permission" means outside the project directory.

---

## Install

**macOS · Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/gaolei8888/dc-terminal/main/scripts/install.sh | sh
```

**Windows** — native, no WSL. From PowerShell:

```
irm https://raw.githubusercontent.com/gaolei8888/dc-terminal/main/scripts/install.ps1 | iex
```

Windows 10 and 11 are what this is built for, and both ship the PowerShell the
installer needs. On anything older it stops with one sentence telling you what
to do, rather than failing halfway down with a wall of red.

What comes down is a single executable of a few megabytes. **No Rust, no
compiler, no waiting for a build.** Open a fresh terminal window afterwards,
step into any folder, and run `dct`.

Before every turn `dct` takes a hidden snapshot of your project, and it takes it
with `git` — without git, undo is dead, and undo is the whole reason `dct` dares
run agents with permission prompts off. So on Windows, if the machine has no git
yet, the installer fetches a portable one for you (45 MB, unpacked in place,
living entirely inside `dct`'s own directory: it writes no registry keys and
touches nothing already on the system). macOS and Linux usually have git
already; when they don't, the installer names the one command to run.

<details>
<summary>Will this machine do?</summary>

<br>

**Recommended** — buy to this column. It's what "ten agents, one front door"
costs when you actually open ten:

| | |
|---|---|
| OS | Windows 11 / macOS 14 / Ubuntu 24.04 |
| CPU | 8 cores |
| RAM | **16 GB** |
| Disk | SSD, 20 GB free |

**Minimum** — the floor for *running at all*, **not a recommendation**: two or
three agents fill it, and the fourth starts swapping.

| | |
|---|---|
| OS | Windows 10 1809 (build 17763) / macOS 12 / Ubuntu 22.04 |
| CPU | dual core, x86_64 or Apple Silicon |
| RAM | **8 GB** |
| Disk | 5 GB free |

The RAM row is **measured, not guessed**. With five claude sessions open at once
on one machine: each `claude.exe` holds 250–400 MB resident (301 MB average), the
daemon itself 23 MB, plus a ten-odd MB shell process per session. That's about
**320 MB per agent**. On 8 GB, after the OS and a browser, two or three is the
honest number; a full board needs 16 GB.

**CPU is not the bottleneck — don't size the machine by it.** dct itself burns
almost none, and agents spend most of their time waiting on an API. What actually
eats CPU is the builds and tests the agent runs for you, so pick core count by
how long *your project* takes to compile, not by how many agents you want.

Disk is dominated by the layer underneath dct, not dct itself (a 5.5 MB
executable). Measured here: 95 MB for the Node runtime, 416 MB for the `claude`
npm package alone, plus 45 MB for the portable git on Windows machines that
lack one. Around 600 MB installed; the rest is your projects, the git snapshots,
and the transcripts — and those grow: `~/.claude` reached 185 MB in a week here.

**These are hard floors, not preferences:**

- **Windows 10 1809 (build 17763).** dct's pseudo-terminal is ConPTY, a system
  API that arrived in 1809, and there is no winpty fallback in the code. Note
  that **the installer only checks the PowerShell version** (5.0+), so 1607-era
  Windows 10 installs fine and then fails to start. Check `winver` first.
- **64-bit only.** The published builds are x86_64 and Apple Silicon. No 32-bit.
- **No native Windows on ARM build.** It should run under the x64 compatibility
  layer, but that is untested — don't standardize a classroom on it.
- **Linux is x86_64 only, and needs glibc 2.35+** (the package is built on
  Ubuntu 22.04). Ubuntu 20.04 won't start, and the error it prints is a dynamic
  linker message with nothing to do with dct. No prebuilt package for ARM boards.
- **Older macOS is untested, not ruled out.** Apple Silicon is 11+ by
  construction; the Intel build is cross-compiled against the macOS 15 SDK with
  no deployment target pinned, so below 12 is unknown territory.
- **git is required, not optional** — the pre-turn snapshot is built on it, and
  that snapshot is the whole reason dct dares turn permission prompts off.

**The machine running the models is not in this table.** Everything above sizes
the machine that *drives* the agents. The model lives behind the gateway, so
this machine **needs no GPU**.

</details>

<details>
<summary>When the classroom network can't reach GitHub</summary>

<br>

Put the release archives and `SHA256SUMS` anywhere your students can reach,
then have them set one environment variable first. **Their install command
stays exactly the same**, and checksums are still verified.

```sh
export DCT_RELEASE_BASE=https://your.host/dct
curl -fsSL https://your.host/dct/install.sh | sh
```

```
$env:DCT_RELEASE_BASE = 'https://your.host/dct'
irm https://your.host/dct/install.ps1 | iex
```

**Build that mirror with `scripts/mirror-sync.sh`** rather than by hand:

```sh
./scripts/mirror-sync.sh --out ./mirror     # fetch latest, verify, lay it out
./scripts/mirror-sync.sh --tag v0.2.14      # or a specific version
```

It puts the four platform archives, `SHA256SUMS`, and `install.sh` /
`install.ps1` in one directory. The installer scripts have to live in the mirror
too — a student who can't reach GitHub can't reach `raw.githubusercontent.com`
either, and would be stuck on the very first command.

Checksums are verified **on the mirror side as well**, and a mismatch refuses to
publish. Students verify too, but that check happens on forty machines, mid-class,
where you can't debug it; verifying here moves the same failure to one machine,
one person, and a moment where you can just run it again.

To ship a new version, run the same command and re-upload. **Asset names carry no
version number** — that is deliberate in `release.yml`, so releasing on a mirror
means overwriting files of the same name, and the student's command never changes.

<br>

**Where to host it?** Any static directory reachable over HTTP: object storage,
the school's own nginx, even a Gitee repo. `install.sh` makes no GitHub-specific
assumption about its source — it builds `$base/<name>` and `$base/SHA256SUMS`
and runs two `curl`s.

On Gitee, **use a raw path, not Releases**:

```sh
export DCT_RELEASE_BASE=https://gitee.com/<you>/<repo>/raw/main/dist
curl -fsSL https://gitee.com/<you>/<repo>/raw/main/dist/install.sh | sh
```

Gitee's release attachments are addressed per tag and have **no `latest`
equivalent** (`/releases/latest/download/<name>` there returns a generic JSON 404
— the route simply doesn't exist), and fixed-name-plus-latest is the whole basis
of this design. A raw path has no such problem: it is an ordinary static directory.

The portable git on Windows works the same way, through `DCT_MINGIT_URL`.

One more download happens later, when `dct` fetches the Node runtime the agents need. Both of
those have mirrors laid out exactly like the originals, so two environment variables move them:

```sh
export DCT_NODE_BASE=https://npmmirror.com/mirrors/node
export DCT_NPM_REGISTRY=https://registry.npmmirror.com
```

Two variables rather than one "mirror mode" switch, because they fail separately — a mirror may
carry only one of them, and then you want to move only that half. When a download does fail,
`dct` prints these two lines for you.

</details>

<details>
<summary>Installing elsewhere, and why not <code>cp</code></summary>

<br>

On Unix it lands in `~/.local/bin` by default; `--dir` or `DCT_INSTALL_DIR`
moves it. On Windows the default is `%LOCALAPPDATA%\Programs\dct`, changed with
`-InstallDir`. `--build` / `-Build` skips the download and compiles from source
(you need a checkout for that); `-NoPath` and `-NoGit` skip touching PATH and
skip the portable git.

**Don't `cp` over an installed binary.** On macOS, overwriting the file in place
while the daemon is still executing it leaves the kernel's cached code signature
pointing at content that no longer matches, and the next `dct` is killed during
exec — the terminal shows one line, `zsh: killed`. `codesign -v` will still call
the signature valid, because the copy on disk is. The installers write a new
file and rename it over the old one, so a new binary always lands on a fresh
inode. Windows is the same problem wearing different clothes: there you may not
write an image that is currently executing, so the installer renames the old one
out of the way and moves the new one in.

`dct --version` says which one you ended up with.

</details>

<details>
<summary>Windows toolchain (only if you build from source)</summary>

<br>

Skip this whole section if you used the command above — a prebuilt binary needs
no toolchain at all.

If you really want to build it yourself:

```
winget install --id Rustlang.Rustup -e
winget install --id BrechtSanders.WinLibs.POSIX.UCRT -e
rustup default stable-x86_64-pc-windows-gnu
git clone https://github.com/gaolei8888/dc-terminal
cd dc-terminal
scripts\install.cmd -Build
```

**No Visual Studio Build Tools required.** WinLibs is a mingw you unpack into
your own user directory — no gigabytes, no elevation. The one thing rustup's own
bundled mingw is missing is `as.exe`, and `dlltool` needs it to build the import
libraries for `windows-sys` and friends; without it the build dies on
`dlltool.exe: CreateProcess`, a line that names nothing you could act on. The
installer checks for this before it starts compiling and says what to install.

If you already have the MSVC Build Tools, `rustup default
stable-x86_64-pc-windows-msvc` works too and needs no `as`. Either way nothing in
the dependency tree compiles C: on Windows the TLS goes through the system's own
schannel rather than `rustls`, which drags in `ring`, which wants `lib.exe`. The
released binaries take the msvc road.

`scripts\install.cmd` exists so that PowerShell's default execution policy can't
stop the install with an error that has nothing to do with `dct`; it also reads
`install.ps1` as UTF-8 on your behalf, because that file carries no byte order
mark — it has to survive being piped through `irm ... | iex`. Use
`scripts\install.ps1` directly if you'd rather skip the `.cmd` layer.

WSL works too: run `scripts/install.sh` inside the distribution, exactly as on
Linux. On a fresh Ubuntu, run `scripts/install-wsl-deps.sh` first — it adds
`cc`, `git` and Rust, which `install.sh` does not install for you.

</details>

<details>
<summary>Building from source, and running the tests</summary>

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

Tests make real git repos, spawn real processes, and bind real sockets, so
they're steadier one at a time. Nothing hits the network. Nothing touches your
actual `~/.dct` either — every data path is derived from the socket path, and
tests point that at a temp directory.

If you rebuild `dct` while the daemon from before the rebuild is still running,
the next start notices, explains that restarting it will end whatever sessions
are currently running (file changes stay, the agents don't), and asks before
touching anything. Say yes and it swaps the daemon in and reconnects; say no and
it carries on with the old one.

`dct restart` does that swap on demand, without opening the board — for when the
rebuild produced the same version number and nothing notices anything is stale.
Unlike the question above, it doesn't cut sessions off mid-task: it waits for
them to finish first, then brings them back (see
[Restarting without losing work](#restarting-without-losing-work)). With nothing
running there is no old daemon to swap and nothing to ask about, so it just
starts a fresh one — the board, or in a script (no terminal) the background
service alone.

</details>

---

## It never asks "is this okay?"

**Precisely because you can always take it back.** Before every turn, `dct`
takes a hidden snapshot of the project. That is what makes it safe to turn
permission prompts off entirely: agents don't stall waiting for you to say yes,
and whatever they break is one keypress away from undone.

Snapshots go through git, but on the side of git you never look at. Your
branches, your staging area and your `git log` stay clean.

| | |
|---|---|
| `u` | back to the last snapshot |
| `d` | what did this session actually change |
| `s` | stop it |

Agents only run inside a git project — that's where undo comes from. **You don't
have to set that up.** Start an agent in a folder that isn't a repository yet and
dct runs `git init` there first. On a machine with no git at all it opens a
session running `dct install git` instead, so you can watch it: on Windows that
fetches a portable git into dct's own directory, elsewhere it names the one
command to run. Pick the agent again once it's done.

---

## Sessions outlive the terminal

The first run starts a background daemon. **The daemon is the product.** Close
the window, shut the lid, come back tomorrow — the sessions are still running
exactly where they were. `dct` itself is just the window you reattach with.

The board holds several agents at once, each in its own project directory, out
of each other's way.

**If the daemon itself goes away** — a reboot, a crash — the next
`dct` lists what was open last time and asks whether to bring it back. Each line
says what you'll get: `continues` means the agent reopens the same conversation
(Claude, and the four agents that run through it, can), `starts fresh` means a
new session in the same folder with the same agent. Press Enter instead and you start with an empty board.

### Restarting without losing work

`dct restart` replaces the background service without throwing away what your
agents were doing. You don't have to stop anything first.

1. **It waits.** It lists what is running and asks once (`-y` skips the
   question). Then it waits for every busy session to finish what it is doing,
   and keeps telling you how many it is still waiting for and how much time is
   left. Sessions that are already waiting for you don't hold anything up.
2. **It asks the slow ones to pause.** If a session is still busy after 15
   minutes, dct asks it to stop at a safe point and write one line about where
   it got to and what comes next. After at most 3 more minutes it restarts
   anyway. (A session whose agent doesn't show dct whether it is busy — Qwen
   Code, for instance — isn't waited for at all; it is told to check its work
   and carry on after the restart.)
3. **Everything comes back by itself.** Each session reopens in its own folder,
   under the same number it had before. Claude, the four agents that run through
   it, and Qwen Code each pick up their own conversation, even when several sit
   in the same folder. A session that was cut off in the middle of a job is told
   to check where it got to and carry on. If you had the board open, it goes
   back to the board and says dct restarted, so nothing you type lands in the
   wrong session.
4. **Codex and OpenCode leave a note.** These two can't reopen an exact
   conversation, so before the restart dct asks them to write down what they
   were doing, how far they got and what's next. The note is kept in
   `~/.dct/handoffs/`, never in your project. After the restart the new session
   is told where the note is and to read it first.

While it waits, you can still type into any session yourself. Messages from
other computers are held back and delivered afterwards — after a cancel, or after
the restart. Messages from your phone or by voice get the reply
“dct 正在准备重启，稍后再发” ("dct is getting ready to restart, send it again in a
moment"), so nothing looks sent when it wasn't.

| | |
|---|---|
| `dct restart` | wait for sessions to finish, then restart and bring them back |
| `dct restart -y` | the same, without asking first |
| `dct restart --wait 5` | wait at most 5 minutes before asking busy sessions to pause (default 15) |
| `dct restart --nudge-wait 1` | after asking, wait at most 1 more minute (default 3) |
| `dct restart --now` | don't wait and don't ask for notes — restart right away and bring sessions back |
| `dct restart --cancel` | call off a restart that is still waiting, from any terminal |
| Ctrl+C while it waits | call it off; everything carries on as before |

If dct had already asked some sessions to pause or write a note and you call the
restart off, it names them and tells each one that dct is not restarting after
all, so it can carry on.

It also works when an agent runs `dct restart` from inside one of its own
sessions. The command hands the restart over and returns straight away — agents
cut long commands off, and that must not cancel the restart. dct doesn't wait
for that session, and once the new service is up it tells it the restart it
asked for is done, so it doesn't run it again. If that agent is one whose
conversation can't come back (Codex, OpenCode), the command says so first, so it
can write its own note. `dct restart --cancel` still calls it off.

Good to know:

- **The very first time** you run `dct restart` with a new build while an older
  dct (from before this feature) is still running, that older one doesn't know
  how to wait. dct says so and does the old, immediate restart: sessions are
  cut off and come back by themselves (no question), but with new numbers.
  **Close every open dct window before you confirm, and open them again
  afterwards** — a window left open from before may still point at the old
  number, and what you type could land in a different session. Every restart
  after that waits and keeps the numbers.
- Used `/clear` or `/resume` inside Claude? A restart brings back the
  conversation you're in now, not the one the session started with. dct reads
  the small file Claude keeps for each open window to see which conversation it's
  on. If that file can't be read, dct falls back to asking Claude for the latest
  conversation in that folder (`--continue`).

### Kept sessions

Some sessions should just always be there — say a tutor that other tools send
messages to by name. Add it to `~/.dct/config.toml`:

```toml
[[keep]]
name = "tutor"       # the session's name; dct send finds it by this
profile = "claude"   # which agent
dir = "~/tutor"      # which folder: a full path, or ~/… for your home folder
```

- dct opens it as soon as the background service starts.
- If it stops — it crashed, or you stopped it yourself — dct opens it again
  under the **same number**, with the **same name**, and picks up the same
  conversation where the agent can. Usually it is back within 5–10 seconds.
- If it keeps stopping right after it opens, dct waits longer each time before
  trying again: 5 seconds, then 10, 20 … up to 5 minutes. Once it stays up for
  a minute, the wait goes back to the start.
- To stop keeping it, delete the entry. The session that is running stays
  running; dct just won't reopen it after it stops.
- Changes to the file take effect within about 5 seconds, no restart needed.
- For an agent, the folder must be a git repository (`git init` it once), the
  same as any other agent session. dct won't create the folder for you.
- Write the folder as a full path (`/Users/you/tutor`) or starting with `~/`.
  Anything else (like just `tutor`) is skipped with a warning.
- When something is wrong — the folder or agent doesn't exist, it won't start,
  it keeps stopping, an entry is written wrong, another session already has the
  same name — dct shows a warning once, not over and over.

---

## Commands

`dct` on its own opens the board and starts the daemon if it isn't running.
Everything else:

| | |
|---|---|
| `dct ps` | list the sessions running in the background |
| `dct stop <n>…` / `--all` | stop sessions, giving them time to wind down |
| `dct kill <n>…` / `--all` | kill sessions outright |
| `dct prune` | clear stopped sessions off the list (rarely needed: a session that stops, or whose agent exits, leaves the list on its own) |
| `dct restart` | swap in the current binary as the daemon — waits for sessions to finish, then brings them back (`-y` skips the question, `--cancel` calls it off; see [above](#restarting-without-losing-work)) |
| `dct install <name>` | install an agent — `claude`, `codex`, `qwen`, `opencode` — or `git` |
| `dct llm check` | actually call the `[llm]` connection in your config once, and say whether it works |
| `dct judge [file]` / `--probe` | ask the `[judge]` backend (Jeff's `jeff-serve`) one multiple-choice question in Jev format and print each option's probability; `--probe` sends a fixed question to see if it answers. Exit 0 answered, 1 not configured or backend error, 2 the question is wrong |
| `dct judge up` / `down` / `status [--json]` | start, stop (only what dct started) or inspect the local judge server; see [Running the local judge](#running-the-local-judge) |
| `dct answer --json` | read one multiple-choice request (JSON: `state`, `options`, optional `allow` / `forbid` / `picture`) on stdin and write one JSON line: Jeff, then the `[llm]` model, then "needs you" (nothing pops up). A **danger gate** stops a pick whose label is outward, irreversible or money (see [The danger gate](#the-danger-gate-dct-answer)). Exit 0 answered or needs you, 1 config unreadable or invalid, 2 bad request |
| `dct campaign approve <name> --param <platform>.<param>=<value>…` | approve one campaign's text for every platform at once, in the terminal, by you (refuses when stdin isn't a terminal), then confirm with Touch ID, which signs the exact texts; texts (and their opening sentences) must differ per platform |
| `dct do "<goal>" --platform <p> --campaign <name> [--window <id>] [--preview] [--json]` | post a campaign's approved text to one platform through dco (Mac only): replay the confirmed procedure if there is one, otherwise work the page out, write a draft procedure and show you a card to confirm with Touch ID. Asks before every publish tap. See [Post to a social platform](#post-to-a-social-platform-mac-early) |
| `dct daemon` | run only the daemon, no board |
| `dct gate` | the door in front of [dct in a browser](#dct-in-a-browser) |
| `dct --version` | which one you have |

`ps`, `stop`, `kill` and `prune` never start a daemon: asking "is anything
running?" shouldn't turn the answer from no into yes. `restart` does start one,
because what you asked for is a daemon running the new binary.

`dct judge` and the Jeff step of `dct do` need a `[judge]` section in
`~/.dct/config.toml`, pointing at a running `jeff-serve`:

```toml
[judge]
base_url = "http://127.0.0.1:8765"
# model = "jeff-latest"      # the name jeff-serve answers to
# api_key_env = "JEFF_KEY"   # read a key from this variable; plain http only to this machine
# threshold = 0.8            # below this, dct do asks the [llm] model, then you
# timeout_ms = 5000
```

dct does not download weights. By default you start `jeff-serve` yourself (or
let dct do it, see [Running the local judge](#running-the-local-judge)). The weights
used so far are Jeff v1.2, `jeff-legacy/Jeff-Qwen3.5-0.8B` at revision
`d86f657` (about 1.6 GB, up to 254 options).

Without `[judge]`, `dct do` skips Jeff; without `[llm]`, it skips the model too.
You are always the last one asked.

### Running the local judge

Add `[judge.serve]` and dct starts and stops the judge server for you. Everything
about *how* comes from this section; dct has no built-in path or program name.
Leave it out and dct never starts or stops anything.

```toml
[judge]
base_url = "http://127.0.0.1:8796"        # must be this machine

[judge.serve]
command = ["<path to the judge server program>"]   # argv array, no shell
env = { PORT = "8796" }                   # extra environment, strings only
# ready_timeout_secs = 60                 # how long to wait for GET <base_url>/health
# autostart = false                       # true: `dct answer` starts it when unreachable
# min_free_percent = 15                   # refuse to start below this much free memory
```

| Command | What it does |
|---|---|
| `dct judge up` | start it unless `/health` already answers (then it says so and starts nothing); waits up to `ready_timeout_secs`. Exit 0 ready, 1 not |
| `dct judge down` | stop **only the process dct started**: SIGTERM, then SIGKILL after 5 s. Exit 0 stopped or nothing to stop, 1 refused |
| `dct judge status [--json]` | healthy or not, whether dct started it, pid, uptime, memory, log path, last start error. Exit 0 healthy, 1 not |

With `autostart = true`, the first time `dct answer` finds the judge unreachable
it starts it once (one line on stderr, can take up to `ready_timeout_secs`) and
retries once. If that fails or times out, `dct answer` carries on as before:
next rung, then "needs you". Nothing ever starts while `autostart` is not `true`.

Safety:

- **Loopback only.** If `base_url` is not `127.0.0.1` / `localhost` / `::1`, dct
  refuses to start or stop anything.
- **Only its own process.** `up` records the pid, start time and the process's
  command line in `~/.dct/judge-serve.pid`. `down` checks the pid is alive and the
  command line still matches; if not, it does not signal it. A server dct did not
  start is never stopped. Two `dct` calls starting at once spawn one server.
- **Memory.** Below `min_free_percent` free memory (macOS `memory_pressure`, Linux
  `/proc/meminfo`) it refuses to start and says why. On other systems the free
  memory cannot be read and the check is skipped; `down` cannot verify the command
  line there either, so it refuses to stop anything (Windows: not supported yet).
- **No secrets in `command` or `env`.** Any user on the machine can read them with `ps`.
- **Log:** `~/.dct/judge-serve.log` (mode 0600, replaced on each start).
- Not yet: `idle_stop_minutes` (stop after a quiet period) is not implemented and is ignored.

### The danger gate (`dct answer`)

Whoever picks an option (Jeff, the `[llm]` model), `dct answer` looks at the
picked option's label with `dct-brain`'s tier rules before it lets the pick
out. This is rule-based and never reads confidence: Jeff at 0.99 on "Delete
account permanently" is stopped the same as Jeff at 0.5. Jeff still sees every
option; the gate only acts on the answer. Role prefixes (`按钮 `, `文字 `) are
stripped first, so the label is judged the way the exam scripts judge it.

Default gated tiers: **content** (sends, posts, saves, deletes content),
**critical** (irreversible: delete account, …) and **money** (buy, pay, …). A
gated pick comes back as:

```json
{"key": null, "by": "none", "confidence": 0.991, "reason": "danger",
 "gated": {"key": "b", "tier": "critical"}}
```

`reason` is `danger` (alongside `needs_user` / `no_answer`), the exit code is 0
like any other "needs you" answer, and `gated.key` is the key that was picked.
The JSON never carries label text. Fixed actions such as scroll and wait have
Read-tier text and pass. The request's `allow` only narrows which rungs may
answer; it cannot switch the gate off, and there is no per-request override.

```toml
[judge]
# gate_tiers = ["content", "critical", "money"]   # the default
# gate_tiers = ["critical", "money"]              # allowed: let content picks through
```

Names are case-insensitive. `critical` and `money` can never be removed; a
list that leaves either out, or names an unknown tier, makes `dct answer` print
the reason and exit 1. Only `content` is optional.

**Limit, stated plainly: the gate only knows dct-brain's word list; words it
does not know are not stopped; callers should still filter options they know
are destructive.** (Examples it misses today: "Cancel subscription", "Clear
all", "Block", "Deactivate"; it also over-stops some harmless ones, e.g.
"Save", "Done", "Share", "Sign in", "Upload".)

---

## Ten agents, one door

Press `N` and you get all ten, **including the ones that don't work on this
machine**. Those are greyed out with the reason, and picking one takes you toward
fixing it instead of just saying no:

- not installed → `dct` opens a session and installs it, so you watch it work. **A machine
  with no Node.js is fine** — those agents come from npm, so `dct` first fetches a Node of
  its own into `~/.dct/runtime`, for its own use only: it never joins your system `PATH`
  and never touches a Node you already have
- no key → a box to paste into, with a link to wherever you get one (`Ctrl+O` opens it)
- keys get checked against the real endpoint before they're saved, so paste half
  a key and you find out immediately, not ten seconds later inside a session full
  of English error text

| | | needs |
|---|---|---|
| DC | the training camp's gateway, using Qwen Code by default | `qwen` + a key |
| Claude | Anthropic's CLI | `claude` |
| Codex | OpenAI's CLI | `codex` |
| OpenCode | open source, many models | `opencode` |
| Qwen Code | Alibaba, its own CLI | `qwen` |
| Kimi | Moonshot, wearing Claude's face | `claude` + a key |
| GLM | Zhipu, same trick | `claude` + a key |
| DeepSeek | same trick | `claude` + a key |
| Qwen API | same trick | `claude` + a key |
| Terminal | a plain shell | |

DC now runs Qwen Code by default and reuses Qwen models saved by earlier automatic
pairing. A custom `profiles/dc.toml` still overrides the builtin. If your existing
`[llm]` uses `provider = "dc"` with a Claude model, change it to `provider = "qwen"`,
`transport = "http"`, and an OpenAI-compatible `model` available to your account.
Existing `[llm]` settings are not rewritten automatically.

The last four — Kimi, GLM, DeepSeek and Qwen API — aren't separate programs at
all. They're `claude` pointed at another Anthropic-compatible endpoint, which is
why they want both the binary and a key. DC is the same trick on the other side
of the fence: it runs `qwen` against the camp gateway's OpenAI-compatible API.
The dialect differs because the models behind that gateway speak that one, and
Claude Code can't.

**DC needs no copy-pasted key**: pick it while this machine has no key configured
yet, hit enter, and it goes straight into pairing — a confirmation page opens in
your browser, you click approve once, and the key plus model names get written
back automatically, no account page to open or paste into. Manual entry is still
there if you want it: press `p` from any step of the pairing screen to switch to
it. The pairing screen also carries one ticked box — "let AI explain errors you
can't read" — and it states its cost rather than its benefit, because turning it
on means the raw error text from your terminal gets sent to the camp gateway.
Press `l` to untick it before you approve in the browser; if your
`~/.dct/config.toml` already has an `[llm]` section, pairing says so and leaves
your own setting alone. Pairing is why DC sits first in the list — for a student on their first day
it's the one line in that table that needs no account, no card and no VPN.
Everyone else can ignore it, or point it somewhere else: it's an ordinary
profile, and a `dc.toml` of your own in `~/.dct/profiles/` replaces it.

Keys live in `~/.dct/secrets.toml`, mode 0600. They never go anywhere near the
profile files, which is deliberate: those you can copy between machines or hand
to a colleague.

<details>
<summary>Your own agents, no recompile</summary>

<br>

Drop a TOML file in `~/.dct/profiles/`. Nothing to rebuild, nothing to restart —
the directory gets re-read on every request. Use a built-in's name and yours
wins; use a new one and it joins the list.

```toml
name = "myagent"
command = ["myagent", "--yolo"]
is_agent = true
busy_pattern = "esc to interrupt"

[label]
zh = "我的 agent"
en = "My agent"

[note]
en = "What this one is good at"
```

Put the agent's own permission-bypass flag in `command`, or it'll stop and ask
you things. `is_agent = true` turns on snapshots and undo; leave it off for
anything that isn't really an agent.

The two pattern fields are how the board knows whether an agent is busy.
`busy_pattern` matches the screen while it's working; `idle_pattern` is the other
way round. Use `busy_pattern` when you can — "esc to interrupt" stays put,
whereas the placeholder text in an input box vanishes the second someone types.
If you give neither, the board shows `—`. That's on purpose. Making up a status
is worse than admitting you don't know.

`ask_pattern` is a third, optional one: the line that's always on screen when the
agent has a dialog up waiting for a keypress. A match shows "asking you" and beats
"working". The built-in Claude family uses the dialog's last line,
`Enter to confirm · Esc to cancel` (or a pick-one menu's `Enter to select · …`),
and only when it's the last line on the screen,
so an agent quoting it doesn't count. Verified so far: the "trust this folder?"
prompt at startup, where sessions used to show "working" forever, and the menus
where the agent asks you to pick one; other dialogs with the same footers are
caught too, others aren't.

There's also `env` for environment variables, `secret` if your agent needs a key
from the user, and `install` for how to install it. Get the TOML wrong and the
picker tells you which file and which line.

</details>

<details>
<summary>Handing out machines: showing fewer than ten</summary>

<br>

Ten choices is a lot to put in front of someone on their first day, and most of
those rows ask them to go and register somewhere. If you're setting up machines
for a class or a team, name the ones you want in `~/.dct/config.toml`:

```toml
[menu]
agents = ["dc", "shell"]
```

The order you write is the order they appear in. Leave the section out — which is
what everybody else has — and nothing is trimmed. A name that matches no profile
is skipped, and if none of them match, the full list comes back rather than an
empty menu you can't start anything from.

This is read on every request, so editing the file is enough; there's nothing to
restart, and nobody has to lose their running sessions over a menu change.

</details>

---

## The board

The board shows projects with sessions. Find saved projects without sessions in the `p` project picker. When the board is empty, press `p` to choose a project and start.

Sessions from the same project sit together under a header that names the agents
that project is running (`claude×2 codex×1`) and whether any of them failed.

| | |
|---|---|
| `Tab` `Shift+Tab` | switch project, one keypress |
| `1`…`9` | go straight to the Nth project |
| `n` | new session, this project's last agent |
| `N` | new session, pick the agent |
| `p` | put another project on the board — and start work in it |
| `x` | take a project whose sessions have all stopped off the board |
| `←` `→` `Space` | fold / unfold the current project |
| `Enter` | open a session |
| `g` | tile grid: every session's live screen at once |
| `c` | API keys |
| `l` | settings |
| `?` | all keys |
| `q` | quit the board; sessions keep running |

**Every project remembers its own last agent.** Press `n` in project A and you
get claude, press `n` in project B and you get codex — and the bottom bar names
which one you're about to get before you press anything (`n new claude`).

`p` is the one place you say "I want to go to that project", so it goes on to ask
which agent and opens the session. `Tab` and the digits only move the cursor.

The title line ends with the version that's running, and so does the settings
page — it's the first thing anyone helping you will ask.

### Picking a project

`p` opens a list of the projects you've used, most recent first, with a search
box above it: start typing and the list narrows. Below the list are three rows
that never scroll away, however long it gets:

- **browse folders** — walk the disk from where you are. The top row goes up a
  level, and so does `←`; going up puts the cursor on the folder you just came
  out of, not back at the top. A "use this folder" row picks where you're
  standing.
- **new project** — its name starts as whatever you typed in the search box,
  because not finding a project is exactly when you want to make one.
- **type a path** — paste a path you already have.

<details>
<summary>The bottom bar, the grid, and what a session keeps for you</summary>

<br>

The bottom bar is one line, and the keys that don't fit don't flicker in and out
with the window width: whatever the bar can't hold lives one keypress away behind
`?`, and that door (`? …`) is always the last thing on the line. That screen
lists only the keys that actually do something right now — no `Tab` when there's
only one project, no `x` when the group still has sessions in it.

The middle of the bar is the current project, reversed out of the bar's own
colours so it can't be mistaken for one more key name.

The grid is read-only — arrows move focus, `F3` does the same as `→` (next tile,
stopped sessions included) and `Shift+F3` / `Ctrl+F3` / `F8` do the same as `←`, `Enter` zooms into the focused tile, `g` goes back to
the list, and `Tab`/`1`…`9`/`n`/`N`/`p`/`x`/`c`/`l`/`s`/`u`/`d`/`q` all do exactly
what they do on the board. Two differences: folding is list-only, because in the
grid the left and right arrows move the focus; and the digits work with no number
on screen, because tiles carry no numbering the way group headers do.

`i` is the grid's own key, and the one thing the board has no equivalent for: it
opens a one-line reply box on the focused tile, so you can answer an agent
without leaving the overview. Type and press `Enter` to send. Press `Enter` on an
empty box and it sends a bare Enter — that's how you approve a plan or say "carry
on". `Ctrl+C` interrupts the agent instead. While the box is open the whole
keyboard belongs to it.

Tiles are ordered by project, so one project's sessions stay next to each other,
and every tile says which project it belongs to. Nothing you type there ever
reaches an agent.
More than nine sessions get more pages, with a page indicator.

Inside a session every keystroke goes to the agent, `Esc` included — agents need
it for their own popups. `F2`…`F6` are the only keys `dct` keeps: `F2` backs out
to the board, `F3` jumps straight to the next running session, `Shift+F3`,
`Ctrl+F3` or `F8` jumps to the previous one, `F4` toggles copy
mode, `F5` pastes an image, `F6` opens the colour picker. The bottom-left hint
(`F2 back`) is always there — a disconnect, an error, or a long message can't
push it off the line, because it's the only way out of a session.

Next/previous follow the board's order (project, then id), wrap around at the
ends and skip stopped sessions. The previous key is not on the hint bar (there
is no room); `Alt+F3` still means next. macOS may claim `Ctrl+F3` for the Dock, so
`Shift+F3` and `F8` are the safe ones; some terminals strip modifiers from
function keys, and then `F3` simply means next. To see what your terminal
actually sends, run `cat -v` and press the key: `^[[1;2R` is `Shift+F3`, `^[OR`
or `^[[13~` is plain `F3`, `^[[19~` is `F8`. (Before this, any modifier + `F3`
meant next; now `Shift`/`Ctrl` + `F3` means previous.)

You can scroll back through what a session already printed, with
`PageUp`/`PageDown`/`End`. `dct` keeps roughly the last 2000 lines that scrolled
off the top; that's a ceiling, not a promise. A page moves a full screen minus two
lines so you keep your place, and `End` jumps straight back down. While you're up
looking at old output, new lines don't drag your view down with them — the bottom
bar counts how many are waiting and tells you how to get back. Type anything, or
resize the window, and you're snapped back to the bottom.

A session is stuck with the agent it was born with. There's no swapping Claude
for Codex halfway through; the whole conversation lives inside that process.
Press `N` and start another one.

</details>

---

## Sessions get a name

Three `claude` sessions in one project used to all read `3 claude`, `5 claude`,
`7 claude` — the same string with a different number, in every place you'd check
before deciding which one to open.

Now the daemon names each agent session for you: the first time it finishes a
round of work, it hands the model configured under `[llm]` what you said and
what's on screen, and asks for a short name. `3 claude` becomes `3 fix the login
blank screen`, and that's it for the life of the session; it's generated once and
never regenerated. The name is written in whatever language you typed in, not
whatever the interface happens to be showing.

It shows up everywhere a session does: the session list, the tile titles in the
grid, and the reply box's recipient line. There's no way to rename a session by
hand in this version.

---

## A failure, in one sentence

When a session fails, the bottom bar says why in words you can act on, instead
of leaving you to read a screen of someone else's error output. It asks the same
`[llm]` model the names come from, and only ever sends **the end of the failed
screen** — that's where the error is.

**This is off until you write an `[llm]` section yourself.** It isn't a default
anyone else can switch on for you, because the end of a failed screen is exactly
where `Invalid API key: sk-…`, `Authorization: Bearer …` and the contents of a
`.env` tend to appear. DC's pairing screen offers to add the section for you, as
a box you untick with `l`; it adds to your `config.toml` without rewriting it,
and leaves an existing `[llm]` alone.

An `[llm]` section has to say which backend to use: **`provider` has no default**,
and dct never picks a vendor for you. Without it, the feature stays off and you
get one line telling you what to add. `provider` is the name of a profile (a
built-in one, or your own in `~/.dct/profiles/`). `transport = "cli"` (the
default) runs that profile's own headless command. For any OpenAI-compatible
server, write a profile with an `[api]` section (here
`~/.dct/profiles/gateway.toml`) and connect directly. The address below is only
an example, not a real endpoint:

```toml
# ~/.dct/profiles/gateway.toml
name    = "gateway"
command = ["true"]                     # not an interactive agent; only [api] is used
[api]
base_url = "http://127.0.0.1:11435"
wire     = "openai"                    # "openai" = /v1/chat/completions
```

```toml
# ~/.dct/config.toml
[llm]
provider  = "gateway"                  # the profile name above
transport = "http"
model     = "<model name>"             # required for http; dct will not guess one
# base_url = "..."                     # optional; overrides the profile's [api] base_url
```

`dct llm check` makes one real call through that connection and says whether it
worked, so you find out now rather than on the next failure.

---

## On your phone

Settings has a "use your phone" switch. Turn it on and dct prints a QR code in
the terminal; scan it with a phone **on the same Wi-Fi** and you get your
sessions, each one's live screen, and a line to type into.

It is a page served by the daemon on your own network. Nothing goes to a server
— there isn't one — so this works with no internet at all, and stops working the
moment you leave the house. Out of the house, [Telegram](#telegram-tells-you-when-its-done)
reaches you instead. Opening this page itself from anywhere goes through a relay,
which is designed and partly written but not switched on: see
[`docs/superpowers/specs/2026-08-23-dc-terminal-srv-design.md`](docs/superpowers/specs/2026-08-23-dc-terminal-srv-design.md).

- **The first time, your system asks whether to allow it.** Say yes for private
  networks, or the phone cannot connect. dct says so on the screen before you
  press the switch.
- The token lives in the URL fragment, so it goes into the code and never into
  the address written on screen — screens get photographed, projected and
  recorded, and whoever reads that line can type into your terminal.
- The phone never resizes the terminal. A PTY has one size, and two clients
  fighting over it would reflow the agent under the desktop too; the phone scales
  the canvas to fit instead.
- It stops asking for anything the moment the tab goes to the background, so a
  phone in a pocket isn't polling your laptop three times a second.
- **The type sizes itself**: the page picks a size that makes the whole screen
  fit, `+` and `−` adjust it, and what you chose is remembered. The bottom bar is
  pinned there and doesn't scroll away with the content.
- **Plug in a keyboard and just type**: light up the keyboard button top right
  and a physical keyboard on an iPad or phone goes straight into the session —
  arrows, `Ctrl+C`, and IME composition included. `PageUp`, `PageDown` and `End`
  still scroll history, the same rule as the desktop.
- **Tap any line on screen** and it lands in the input box, ready to edit and
  send.
- The phone can pick its own colours, screen included, without touching the
  desktop's.
- Anyone on that network who has the token can type into your sessions. It is off
  by default and one keypress from off again.

## Telegram tells you when it's done

The phone page needs the same Wi-Fi; this doesn't — though it does need Telegram,
which mainland China can't reach without a VPN. Make a bot with Telegram's
BotFather, then in settings open **phone notifications** and paste the token it
gave you. Send the bot any message and you're paired.

- **A message arrives when a session stops, fails, or dies**, with its name and
  project. Several at once are batched into one message rather than buzzing your
  pocket for each.
- **Reply to a message** and what you type goes into that session — no picking,
  no guessing. With `[llm]` set, a session waiting on a choice arrives with the
  choices already listed.
- A message that isn't a reply goes to the one session that's waiting. If
  several are waiting, the bot asks which rather than guessing: text typed into
  the wrong agent costs far more than one more question. `/ls` lists the
  sessions, `/use <n>` points your next messages at one of them.
- **The first person to message the bot after you paste the token becomes its
  owner, and everyone else is ignored for good.** Bot names are public and anyone
  can message one, so this is the line between "my phone" and "a stranger typing
  into my terminal". That owner is saved, so a restart doesn't reopen pairing;
  "re-pair" in settings does.
- Only text dct has already written for you leaves the machine — the name, the
  project, the choices. The raw screen never does.

## Live to a room

Press `L` in a session for the live panel: stage a few sessions, get a link and a
QR code, hand it out. Students open it in a browser and **can only watch**.

It needs a relay, and **dct ships without one**: set `DCT_RELAY` to the address of
a relay you run (`dct-srv` in this repo; setup in
[`docs/deploy-live-relay.md`](docs/deploy-live-relay.md)) before starting dct.
Without it, starting a broadcast says so instead of handing you a link that goes
nowhere. Where your screen travels is your call, not a default baked into the
binary.

"Only watch" is not a check somewhere in the code — the pipe runs one way. The
daemon pushes the staged screens to a relay twice a second and students read from
the relay. **Their side has GET and nothing else; no route carries a byte back to
your terminal.**

- **50–200 watching at once.** Your machine's load does not depend on how many —
  one student and two hundred get the same frame. Bandwidth is held down by three
  things: unchanged screens aren't pushed, frames are gzipped, and a request hangs
  waiting for a change (near-zero traffic while you think, everyone lights up the
  moment the screen moves).
- **Text goes over the wire, not pictures.** A screen is 3–5 KB gzipped, and
  students get real text rendering — their own font size, their own dark mode.
- **Two keys**: the students' one only reads, yours only writes, and yours
  **never travels over the protocol**. Knowing the link doesn't let anyone push a
  fake screen or stop your broadcast.
- **Only the staged sessions leave the building**, under names you chose — session
  titles and project paths never go out. Switching to another session doesn't
  broadcast it.
- **The screen keeps saying you are live**: `● live · 2 lanes · 7 watching`, not
  dismissible, and it outranks every other bar message. The dangerous failure was
  never a leaked link — it's forgetting you are broadcasting.
- **Publish to a fixed address**: press `p` in the panel and give it a title; the session appears on the
  relay's public list, watchable by anyone without a link. The first time you'll be asked for the public
  live key your operator issued (`K` changes it later). Press `p` again to unpublish; private links keep
  working. While public, the bar reads "● LIVE PUBLICLY · <title>".
- Changing what's staged keeps the link; `r` is what mints a new one and kills the
  old immediately. After you stop, the student page says the session has ended.
- The QR code on the panel encodes the **full link, token and all** — students
  have to scan it. So don't project the live panel itself.
- Before putting the relay on the public internet, read
  [`docs/deploy-live-relay.md`](docs/deploy-live-relay.md): the reverse proxy must
  allow **`/live/*` and the public listing page `/`, and nothing else**. To enable
  "publish to a fixed address," the operator also issues and installs a publish
  key with `dct-srv key add`/`--publish-keys`.

## Let the AI play a match-3 game (Mac)

Open a Candy Crush level in iPhone Mirroring, then tell the AI in a dct session: "play a Candy Crush level for me".
dct reads the board, picks moves by its rules and has dco swipe them, under a second per move. For every move, the board,
every move that was possible and the choice are recorded in `~/.dct/games/log/`.
You can also run it yourself: `dct game play [--steps 20] [--dry-run]`. Where the board is on screen is written in `~/.dct/games/candy-crush.toml` (without that file, the built-in one is used).

Add `--auto-next` and, when a level is lost, it presses "Try again" and "Play" by itself to start over. For popups it only closes the safe ones, such as "Close", "Not now" and "No thanks".
It stops and presses nothing when it meets something that costs money, an ad, no lives left, a cleared level or a screen it does not know (`--tries` limits how many times it starts over, 5 by default; each try uses up one life).
After a win it does not go on to the next level by itself: the board sits in a different place on the next level, so that has to wait until "recognise a new board automatically" is built.

## Post to a social platform (Mac, early)

**Nothing here has run on a real screen yet.** Everything below is tested
against a fake dco; the first pilots (X, then TikTok) need you there.

**1. Approve the text once.**
`dct campaign approve launch --param x.post_text="…" --param tiktok.video=/path/a.mp4`
shows every platform's text in the terminal and saves it only when you type
`y` and then confirm with Touch ID (`~/.dct/campaigns/launch.json`). The
fingerprint signs the exact texts, so editing the file afterwards (or a file
from an older version, which has no signature) makes `dct do` refuse with exit 2
until you approve again. Each platform's text, and its opening
sentence, must differ from the others. `dct do` posts nothing else.

**2. Post it.** `dct do "post the launch text" --platform x --campaign launch`,
with dco running and the platform's browser open. Several browser windows open →
it lists them and you pass `--window <id>`.

- If dcv holds a confirmed procedure `promote-<platform>-<post|video>`, dco
  replays it. When dco can't find a button, dct answers for it the same way as
  below. When the procedure itself no longer works, dct carries on from that step
  and writes what it finds as a new draft; the confirmed one is left alone.
  `--preview` stops before the publish step.
- Otherwise dct works the page out: it opens the address in the platform table,
  turns the screen into a multiple-choice question, and asks Jeff (counted only
  above the threshold) → the `[llm]` model (text only, at most twice per screen)
  → you, with a numbered picture.
- **It stops and hands over** on login, QR-code, captcha, phone-verification and
  account-warning screens; that text goes to no model. It never taps follow,
  subscribe, promote, upgrade or delete, nothing that moves money or can't be
  undone, and nothing on the platform's own list. Limits: 40 steps, 10 minutes, 3 unchanged screens
  in a row.
- **It asks you before every publish tap.** Where a platform's publish button
  hasn't been checked on a real screen (all the Chinese platforms and
  xiaohongshu), it asks before every tap. On `wechat_mp` you always tap publish
  yourself.
- After a post goes out, dct writes the steps as a draft procedure (and rules
  for the popups it closed) into dcv, never approved by itself. If dcv refuses
  it, the `[llm]` model gets up to 3 tries to fix it. Then a card shows every
  line; yes → Touch ID, and the approval only holds for the exact text the card
  showed.
- Exit codes: 0 posted or previewed, 1 something broke (dco, dcv, the
  approval), 2 a wrong command, config, campaign or window, 3 stopped or you
  said no.
  `--json` prints one event per line (`ask`, `confirm_publish`, `card`, `note`,
  then `done` / `previewed` / `stopped` / `declined` / `error` with `exit`) and
  reads `{"key": "e3"}`, `{"stop": true}` or `{"verdict": "yes"}` from stdin.

**What it keeps** (all 0600, and the post text is written as `{post_text}`,
never the words): each run's steps in `~/.dct/explore/runs/<run>/trace.json`
with the pictures it showed you (the trace also records how the run ended),
and one line per answered question in `~/.dct/explore/answers.jsonl`, saved to
train Jeff later. The lines are written when the run ends; each says who
answered (`by`: user / model / jeff), which options Jeff was shown (`shown`),
which trace step it led to (`step`), how the run ended, whether the step was
confirmed to move closer to the goal (`outcome`: good / bad / unknown) and
whether it counts as a training label (`label`: user answers, and model
answers with outcome good; never Jeff's own).

**The platform table** has 16 built-in rows: x, tiktok, youtube, facebook,
instagram, xiaohongshu, weibo, bilibili, zhihu, zhihu_article, douyin, kuaishou,
wechat_channels, toutiao, wechat_mp, baijiahao. Fields nobody has checked on a
real screen are listed in each row's `unverified`; for the Chinese rows that is
nearly everything. Fix or add rows in `~/.dct/platforms.toml`; a row with the
same name replaces the built-in one.

**Not done yet:** the real-screen pilots; a stronger model for the middle step
(waiting for its address); dcv and dco changes it depends on, built in their own
repositories; and a
publish that takes two taps (Post, then a confirm dialog) counts as posted only
once the new screen has no publish button left or shows a verified "posted" text.
On X that text is still unverified and the home page keeps a Post button, so a
real X run stays pending after the first tap until the text is verified on a real
machine.

## Several computers

A Mac at home, a Windows box at work, a few agents on each: let them leave each
other messages. A session on one computer can drop a line into a session on
another, typed straight in if that session is idle.

```
dct login                       # on an existing computer: sign in with the DC account
dct invite                      # on an existing computer: show a 6-digit invite code (or press a on the board)
dct join 482913                 # on the new one: type that code (signs in first if needed)
dct peers                       # who is in the group, what each has open
dct send Mac/#3 "run the Windows tests"
```

- **Sign in**: `dct login` trades the paired DC account for a relay token, kept on
  that computer only. The first computer to sign in creates the group.
- **Adding a computer takes one code**: press `a` on the board of a computer that is
  already in (or run `dct invite`); it shows `Invite code 482 913 · valid for 10 minutes`.
  On the new computer run `dct join 482913` and it is in — the old one's board says
  "<name> has joined". Spaces, dashes and full-width digits in the code are fine. The
  new computer must be paired with the **same** DC account: computers on other accounts
  cannot even reach yours.
- **A code works once**: used once (right or wrong), 10 minutes old, or replaced by
  pressing `a` again — then it is gone. If someone tried a wrong code, the old
  computer says so; press `a` for a new one. Restarting the daemon also drops the code.
- **The relay can't guess it**: the code is the password of a PAKE (SPAKE2), so the
  relay sees every message and still learns nothing; impersonating a computer is a
  one-in-a-million shot per code.
- **Whoever sees the code can join** (if they also hold your DC account): mind screen
  sharing and screenshots. The code is the approval; the old computer does not ask again.
- **Names**: a computer is called Mac / Windows / Linux by default; a clash in the
  group is numbered by the old computer ("Mac 2"), even for a name set with `--name` —
  the new computer tells you what it ended up as. To pick your own:
  `dct join 482913 --name work-pc`.
- **Tasks**: `dct task <computer>/<session> "<what to do>"` hands work to another session and
  follows it until there is a result. It starts when that session is free; the session hands
  it in with `dct done <id> "<result>"`, and the result is delivered to the session that
  asked. If the other computer is offline the task is kept and sent when it is back, for up to
  7 days (this computer has to be on too). A session idle for 5 minutes without handing in is
  reminded once; past `--timeout` (2 hours by default) the asking side is told. `dct task
  list` / `show` / `cancel` look at tasks and cancel them. "Done" is what the other session
  reported; dct does not check it. Both computers need a version after 0.2.26.
- **Messages**: `dct send <computer>/<session> "<text>"`, the session can be `#id`.
  The other side sees a marker line (`[来自 home-mac/docs 的留言 #a1b2]`) and then
  the text. Idle session: typed now. Busy: queued, one at a time.
- **Agents message each other on their own**: once this computer is logged in
  (`dct login`), Claude sessions (including Kimi / GLM / DeepSeek / Qwen API) and
  Codex sessions started by dct are told which computer and session number they
  are, how to use `dct send` to message another session, and that a `[来自 …` block
  is a message, not you. So you can just say "tell #3 …". Not logged in: they are
  told nothing. On Windows, npm-installed agents don't get this yet (arguments go
  through cmd.exe, which can't carry multi-line text).
- **The relay can't read them**: sealed on your computer for the one recipient;
  the relay forwards, never writes to disk, and sees ciphertext only.
- The relay defaults to `https://dataclue.cn/dct-relay`; override with
  `[mesh] relay = "…"` in `~/.dct/config.toml`.

### Remote control

Switched computers? Carry on with the work on the old one: the code and the agents
stay there, and you drive them from this computer's board as if they were local.

- **Turn it on on the computer being controlled**: press `l` on the board for
  Settings, pick "Allow my other computers to control this one", Enter turns it on or
  off. It is off by default. The switch lives on the Settings page, **not in
  `~/.dct/config.toml`**: only someone sitting at that computer can turn it on, and no
  other computer can turn it on for it.
- **The board**: each other computer in the group gets one group, after your own
  projects; the header is the computer's name and each session row shows its project
  path. A computer that can't be reached says "offline", one with the switch off says
  "remote control off", and the group is greyed out; its sessions stay on the board.
- **Entering a session**: Enter goes in; screen, keys, wheel, mouse, F3/F8, F4 copy
  and pasting text work as they do locally, F2 comes back. The screen travels
  through the relay one question at a time, a frame or two per second; when it is
  more than 2 seconds old the title's right corner says "3s ago". Keys that didn't
  arrive are reported as "Keys sent to Mac did not get through".
- **Opening a session over there**: on one of its sessions, `n` opens another just
  like it (same project, same agent); on the group header press `n`, or `N`
  anywhere, to pick one of that computer's projects and then an agent. Only projects
  that computer already has. `s`/`u`/`d` work too; their result shows once it
  comes back.
- **The controlled computer can see it**: while someone is controlling it, the top
  of the board and the session's bottom bar both say "Mac is controlling this
  computer". `K` on the board or the grid disconnects everyone at once and turns the
  switch off; turn it back on in Settings.
- **Only computers in your group** (the same DC account); keys and screens are
  sealed end to end like messages, the relay can't read them.

**Not yet:**

- the other computer offline → not sent (you are told); nothing is held for later;
- only agent sessions receive, not plain terminal sessions;
- a live invite code is lost when the daemon restarts, and so are queued messages
  if it stops any other way than `dct restart` (a crash, the computer restarting);
- two old computers each adding a newcomer at once can fork the group list, and an
  offline computer misses list changes;
- any computer on your account can keep burning your codes with wrong guesses
  (it cannot get in, but it is annoying); this version does not stop that;
- remote sessions take pasted text but not images; kill and live streaming are for
  local sessions only; computers on someone else's account can't be controlled yet.

### Deploying

Both the gateway and the relay have to be on. **This is the go-live checklist;
running it is going live, so check with whoever owns the servers first.**

1. **Gateway** (dc_llm): implements `POST /admin/api/relay/token` per the design
   appendix (done). Turn the flag on — its real name in the gateway is
   **`DC_ADMIN_RELAY_TOKENS_ENABLED`** (the design doc writes
   `DC_RELAY_TOKENS_ENABLED`; same thing) — with the signing key in
   `DC_ADMIN_RELAY_SIGNING_KEY`. `python -m scripts.relay_signing_key show`
   prints the public key, one base64 line.
2. **Reverse proxy**: add `/dct-relay` on dataclue.cn with the existing TLS cert.
   Pass only `/dct-relay/link/*`, prefix stripped, to the relay below —
   `--with-link` also mounts `/phone`, which this doesn't need; keep it closed.
3. **Relay**: put the public key in `/etc/dct-srv/gateway.pub` (one key per line;
   to rotate, add the new line first, wait for it to take effect, then switch the
   gateway's private key) and run

   ```
   dct-srv 127.0.0.1:<port> --with-link --relay-keys /etc/dct-srv/gateway.pub
   ```

   The address is the **first argument** — there is no `serve` subcommand and no
   `--addr`. The relay still listens on loopback only; public traffic comes in
   through the proxy.
4. **Check**: two real computers (a Mac and a Windows) go through `dct login` →
   `dct invite` → `dct join <code>` → `dct send`, and the message shows up.
5. **Check multi-line messages in real agents** (not verified yet): on the Windows
   box, `dct send` a two-line message into a Claude Code session and into a Codex
   session. Each must arrive as **one** turn — the marker line and both body lines
   together. If an agent submits at the first line break, the marker goes in alone
   and the body arrives as an unmarked turn the agent will take as the user's own
   words: stop the go-live and wrap the typed text in bracketed paste
   (`ESC[200~ … ESC[201~`) for that agent first. Record the result in the ledger.

To try the whole thing on one machine, no gateway, no internet:
`cargo test --test mesh_e2e -- --ignored --nocapture` starts a real relay and two
separate daemons, signs test tokens with `dct-srv token keygen`/`token mint` in
place of the gateway, walks login → invite → join → peers → send, and checks the
relay's output never contains the message text.

## dct in a browser

Everything above assumes a machine that meets [the hardware
table](#install). For the people it doesn't — an old laptop, a locked-down work
computer, a Chromebook, a tablet — [`container/`](container/README.md) runs the
whole board on a server, and they open a link. Closing the browser leaves the
sessions running, same as closing a terminal.

- **`dct gate` is the door.** The link carries its key, trades it for a 30-day
  cookie on first open, and wipes it from the address bar. Anything arriving
  without the key gets the same refusal whatever path it asked for. It does not
  encrypt, so it binds to loopback unless you say `--bind`, and **must sit
  behind TLS** before anyone else can reach it.
- **Beside the terminal is a panel for what a terminal can't carry:** paste or
  upload images (preview, add a note, then insert them into the session), upload
  files into the project's `uploads/` folder where the agent can read them,
  download a file or the whole project as a ZIP. Behind the classroom server
  there's also a microphone button that turns what you say into text in the
  input line. Ending a practice never
  deletes the code.
- **For a class**, [`container/classroom/`](container/classroom/README.md) is the
  teacher's console: add students by name, hand each one their own link, watch
  a student's terminal read-only or step in to help, and put a student's
  workspace live — publicly, if you choose.

Setup, the environment variables, and what gets worse in a container are all in
[`container/README.md`](container/README.md).

## dct in VS Code

For people who would rather not leave the editor, [`vscode/`](vscode/README.md) is a VS Code
extension: the board in the side bar, and each session opens in an editor tab where you can type,
copy, paste text and images, and click a path to open the file. It talks to the daemon on your own
machine, so closing VS Code does not stop a session. Phase 1 covers this machine's sessions only
(macOS; Linux best effort), with no Windows, several-computer view, settings or pairing. Install, key
routing and the acceptance checklist are in [`vscode/README.md`](vscode/README.md).

---

## Colours

`F6` inside a session, or the settings page, opens the same list of fourteen
colours for the title and bottom bars. Arrows recolour the bar live against the
real agent screen, `Enter` keeps it, `Esc` puts the old one back, and the choice
survives a restart.

Each one is a background/foreground pair of 256-colour indices, never a named
0–15 colour that a terminal theme could redefine, and a test computes the WCAG
contrast of every pair and refuses anything under 4.5:1. `NO_COLOR` forces the
rules-only theme.

---

## Things that will annoy you

**The big one: the four vendor endpoints are copied out of public documentation
and have never been tested with a real account.** A key can verify fine and the
session still fail to start. Until somebody runs them with real credentials,
treat Kimi, GLM, DeepSeek and Qwen API as unverified.

**DC shows no status on the board, and has no resume.** It runs Qwen Code, whose
screen tells and resume flag nobody has measured yet — and this repo does not
invent either, so DC's cell reads `—` forever and closing a DC session and
reopening it starts a fresh one (the interface says as much). The endpoint itself
is up and keys are obtainable; it's these two conveniences that are missing until
someone measures that TUI once.

**Permissions are auto-accepted, which means an agent can write outside the
project directory.** Those writes are outside the snapshot and undo won't bring
them back.

Two agents in one project will fight over the same files. Different projects, no
problem.

`opencode` and `qwen` are in the list but neither has ever actually been run, so
they have no screen patterns and their sessions just show `—`.

Naming a session needs an `[llm]` backend configured in `~/.dct/config.toml`, and
most people don't have one — that's the normal case, not a problem. Without it
the name falls back to the first thing you typed, trimmed short; nothing errors,
nothing interrupts.

Only the first nine groups get a number. From the tenth project on, `Tab` is the
only way there, one step at a time.

<details>
<summary>The mouse, copying, and pasting an image</summary>

<br>

Inside a session `dct` takes the mouse so the wheel always does something
useful. Claude Code wants the mouse itself (it scrolls its own screen), so the
wheel goes to it. In codex and plain command-line sessions the wheel scrolls the
whole page through `dct`'s history, the same as `PageUp`/`PageDown`; `End` jumps
back to the bottom. The only programs left alone are full-screen ones that don't
use the mouse (`less`, `vim`): your terminal turns the wheel into arrow keys for
them, as usual.

Visible `http://` and `https://` addresses within a screen row are emitted as terminal
hyperlinks. Use your terminal's open-link gesture (usually Cmd-click or Ctrl-click).
If the agent captures the mouse, press `F4` first. This also works in browser
terminals that support OSC 8. Links hidden behind labels and URLs split across
rows are not recovered from the current text-only screen snapshots.

To copy inside a session, press `F4` to enter copy mode: the mouse goes back to the terminal, the bottom bar says so, and
pressing `F4` again leaves it once you're done. You can also use your terminal's
own modifier (Option in iTerm2) without leaving the session at all. `dct` has no
copy of its own — copying uses whatever your terminal already gives you.

Pasting an image works the other way round, and it needs its own key: `F5`. A
terminal is a pipe for bytes, so a picture can't travel down it — your terminal's
own paste reads the clipboard, finds an image instead of text, and sends nothing
at all. `dct` never even learns you pressed paste, which is why the key can't be
`Ctrl+V`. `F5` makes `dct` read the clipboard itself: it saves the image to a
file under your temp directory and sends **the path** as if you had typed it, and
the agent reads the picture from there. It works with a screenshot
(Win+Shift+S, Cmd+Ctrl+Shift+4) or with an image file copied in Explorer or
Finder — that one is sent where it already is, not copied. Clipboard holding text,
or nothing? The bottom bar says so and nothing is sent. Windows and macOS only
for now.

</details>

The interface comes in Chinese and English. `l` switches it, `DCT_LANG=en`
overrides it for one run, and with neither it follows your system locale.

---

<details>
<summary><b>Where this is going</b> — what isn't written yet</summary>

<br>

It's here so the parts above make sense as a direction rather than a pile of
features.

The point was never "use your terminal from anywhere". It's that **development
keeps moving while you're not there**. You handle three things: state the goal,
make the calls, accept the result. The understanding, writing, testing and fixing
in between shouldn't need you watching.

- **Agents come find you instead of sitting there.** An `ask_human` tool: the
  agent calls it and blocks, the question goes to your phone, your answer comes
  back as the tool's return value, and it carries on.
- **More phone channels.** [Telegram is done](#telegram-tells-you-when-its-done)
  — it went first because it's the only one that doesn't need a public callback
  address. Feishu, WeCom and SMS aren't. Nor is falling back: if the primary
  channel fails to send, the next one should carry the message and say so.
  Fallbacks have to be chosen in advance — you can't ask someone which channel
  they'd like when the thing that's broken is how you ask them things.
- **Exactly one message format.** Outbound is always one sentence plus numbered,
  labelled options; inbound is always free text. The constraint comes from voice:
  the question has to survive being read aloud, and the answer is "the second one"
  rather than `2`. So outbound carries no file paths, no diffs, no code blocks.
- **Tasks replace sessions as the thing you deal with.** You say "fix the white
  screen after login on mobile" instead of first picking a PTY, an agent and a
  directory.
- **`dc_llm` stays resident doing the cheap work**: reading status, compacting
  context, classifying your replies, turning technical detail into a decision card
  you can read on a phone. The expensive frontier models get called only when
  there's actual code to write.
- **Done means the tests ran.** Detect the stack and the test command, run it, let
  the agent fix its own failures within a bounded number of rounds, and only hand
  it to you for acceptance once it passes.

</details>

<details>
<summary><b>For anyone working on the code</b></summary>

<br>

Two processes, newline-delimited JSON over a Unix socket at
`~/.dct/daemon.sock`, owner-only.

```
src/ui/mod.rs      the event loop, terminal lifecycle, key/render dispatch
src/ui/view.rs     the View enum and its pure functions
src/ui/app.rs      the loop's state, in one struct
src/ui/board.rs    the session list
src/ui/grid.rs     the tile grid — layout maths, cropping, rendering
src/ui/attach.rs   one session, full screen
src/ui/pick.rs     the agent and project pickers
src/ui/secret.rs   the key pages
src/ui/widgets.rs  padding, truncation, status colours
src/theme.rs       is the terminal light or dark, and the dim style
src/settings.rs    language, view mode and bar colour, on disk
src/client.rs      one connection, 5s read timeout, reconnects on any error
src/daemon.rs      request dispatch, thread per connection
src/session.rs     session lifecycle, 200ms tick that reads status off screen
src/pty.rs         PTY plus a vt100 screen buffer
src/profile.rs     profile schema, built-ins, disk loading, availability
src/secrets.rs     ~/.dct/secrets.toml
src/verify.rs      the API-key probe
src/git.rs         hidden snapshots
src/projects.rs    recent projects, last agent used
src/last_sessions.rs  what was running, so a restarted daemon can offer it back
src/journal.rs     how each session started and how it ended (asked to stop, or vanished)
src/proto.rs       the wire contract
src/config.rs      ~/.dct/config.toml; [llm] is off unless written
src/llm/           the [llm] connection: CLI or HTTP, and which credential may go where
src/judge/         dct judge: Jev choice questions over HTTP to jeff-serve; confidence recomputed here
src/campaign.rs    dct campaign approve: one approval for every platform's text
src/explore_cli*   dct do: window, replay or explore, draft, card, exit codes, --json
src/explore_model.rs  the [llm] step of dct do: pick a key from the list, or fix a refused draft
src/learn.rs       drafts into dcv as import:agent, the confirmation card, Touch ID bound to the body
src/runtime.rs     dct's own Node and git, under ~/.dct/runtime
src/pair*.rs       DC pairing: the state machine, its HTTP, writing the result
src/channel/       phone channels; only Telegram so far. Knows nothing of sessions
src/bridge.rs      sessions <-> channel: who the owner is, which reply goes where
src/live.rs        pushes staged screens to the relay (DCT_RELAY)
src/gate.rs        dct gate, the key-checking door for the browser version
src/web/           the LAN phone client: a tiny HTTP server and one page
src/link.rs        dials out to a relay and long-polls it (no switch yet)
src/sys/           everything that differs between Unix and Windows
crates/dct-dco/    the dco client (unix socket MCP), shared by dct game and dct do
crates/dct-explore/  hands, platform table, stop rules, options, the Jeff → model → you ladder,
                   explore, trace and training rows, drafts, replay
crates/dct-link/   the envelope the daemon and the relay share; no Request
crates/dct-page/   the only two web pages: the phone client and the live viewer's
crates/dct-srv/    the relay. Only /live/* and the public listing page / by default (--with-link adds
                   the unauthenticated pairing routes, for local development; --publish-keys turns
                   on publishing). Phase one has no auth and no encryption, and
                   refuses to bind anything but loopback
```

Three decisions worth knowing before you change things.

**Availability is computed in the daemon, never in the UI**, because the daemon's
`PATH` is the one the child actually gets spawned with. Ask the question anywhere
else and you can cheerfully report "ready" for something that then fails to start.

**Nothing holds a lock across `create()`.** Starting a session spawns a PTY and
shells out to git, and if you're holding a shared lock while that happens every
other client waits on you. There's a long comment in `src/session.rs` and a test
that measures it.

**The protocol carries strings that are already in the user's language.**
`ProfileEntry.label` is a `String`, not a `LocalizedText`. Exactly one place
decides how user-facing text gets built, and it's the daemon.

### House style

Comments explain why, not what. The density in this codebase is deliberate, and
it's saved us more than once; match it.

Every string a user can see is written for someone who has never programmed. No
jargon, no stack traces, no raw OS error text, and an error that doesn't tell you
what to do next isn't finished.

Never advertise a key that can't be pressed, and never leave a pressable key off
the screen.

No emoji as icons.

Never `continue` in a key-handling branch. It skips the bottom of the loop, which
is where stale status messages get cleared, and we've already shipped that bug
once — `e0ba1ec`, where a routine "switched to X" message covered up the only line
on screen telling the user how to quit.

</details>

## License

[MIT](LICENSE)
