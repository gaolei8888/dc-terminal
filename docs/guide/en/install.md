# Install

[← Back to the README](../../../README.md)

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

**Recommended** — buy to this column. It's what "eleven agents, one front door"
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
| CPU | dual core, x86_64 or Apple Silicon (ARM64 too on Linux) |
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
- **64-bit only.** The published builds are x86_64, Apple Silicon and Linux
  ARM64. No 32-bit.
- **No native Windows on ARM build.** It should run under the x64 compatibility
  layer, but that is untested — don't standardize a classroom on it.
- **Linux is x86_64 and ARM64, and needs glibc 2.35+** (the packages are built on
  Ubuntu 22.04). Ubuntu 20.04 won't start, and the error it prints is a dynamic
  linker message with nothing to do with dct. 32-bit ARM still has no prebuilt
  package.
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
[Restarting without losing work](sessions.md#restarting-without-losing-work)). With nothing
running there is no old daemon to swap and nothing to ask about, so it just
starts a fresh one — the board, or in a script (no terminal) the background
service alone.

</details>
