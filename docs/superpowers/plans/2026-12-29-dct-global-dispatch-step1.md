# Global dispatch, step 1: computers report their load

**Goal:** `dct peers` shows how busy each computer is; the data step 2 will rank on travels with it. Linux ARM gets a prebuilt package.

**Spec:** `docs/superpowers/specs/2026-12-29-dct-global-dispatch-design.md` (sections 电脑要多报什么, 分三步)

## Global constraints

- Unreadable value = `None`, shown as 不知道 / unknown. Never guess.
- Old computers must keep working both ways: the new wire field is optional.
- Never run a subprocess or slow read while holding the `Mesh` lock, and never delay a status reply for one.
- Everything from another computer is cleaned before display (`clean_text` / `clean_label` / `sanitize`) and bounded.
- Tests use temp dirs only. Never touch the real `~/.dct`, never run `dct restart`, never install.
- No `cargo fmt`. Commit messages in English, no AI attribution. No branching on profile names.

## Task 1: `src/sys/load.rs`

`pub struct MachineLoad { arch: String, cores: Option<u32>, mem_total_mb: Option<u64>, mem_free_percent: Option<u8>, load_percent: Option<u32>, gpu: Option<Gpu> }`, `pub struct Gpu { name: String, busy_percent: Option<u8> }`; both `Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default`.

- `load_percent` = 1-minute load average / cores × 100 (Unix `getloadavg`); `None` on Windows.
- Memory: Linux `/proc/meminfo`, macOS `memory_pressure` + `sysctlbyname hw.memsize`, Windows `GlobalMemoryStatusEx` (add the `Win32_System_SystemInformation` feature). Reuse `judge::serve::{parse_memory_pressure, parse_meminfo, system_free_percent}`: move them here and re-export or update the callers; do not duplicate them.
- GPU: first line of `nvidia-smi --query-gpu=name,utilization.gpu --format=csv,noheader,nounits`; `[N/A]` busy = `None`; missing command or macOS = `None`. Kill it after 2 s.
- Parsers are pure functions with tests, including garbage and empty input.
- `Sampler`: `latest() -> Option<MachineLoad>` returns the cached value at once and starts one background refresh when it is older than 10 s; never two refreshes at a time. The clock and the reader are injectable so tests do not sleep.

## Task 2: carry it to the other computers

- `StatusBody.load: Option<PeerLoad>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`. `PeerLoad { machine: MachineLoad, projects: Vec<String>, agents: Vec<String> }` in `src/proto.rs`.
- `projects`: the same strings as `Inbox::projects()`, at most 200. `agents`: names of profiles ready to open a session (`ProfileStatus` ready, `is_agent`, not `backend_only`).
- `Inbox` gains `fn load(&self) -> Option<PeerLoad> { None }`; the daemon implements it. If finding ready agents runs commands or touches the disk a lot, cache it in the sampler too.
- `PeerView.load: Option<PeerLoad>`, cleaned in `peer_view`: strings through the existing cleaners, lists capped at 200, percentages of memory and GPU capped at 100.
- `PROTOCOL_VERSION` 29 → 30 with its doc line, every pinned test, **and** `vscode/src/protocol.ts`, `vscode/test/fakeDaemon.ts`, the `PeerView` type there. Last time the VS Code half was forgotten.
- Tests: a `StatusBody` without `load` still decodes; one with `load` decodes under a struct lacking the field; hostile strings are cleaned; lists are capped.

## Task 3: show it

One line under each online computer in `dct peers`, Chinese and English through `i18n`:
`    20 核 · 内存空闲 68% · 负载 3% · NVIDIA GB10 0%`. Unknown parts are left out; no `load` at all → `    负载不知道（那台的 dct 要升级）`. For this computer itself a not-yet-ready sample says `负载还没读到`.

## Task 4: Linux ARM package

- `.github/workflows/release.yml`: target `aarch64-unknown-linux-gnu` on `ubuntu-22.04-arm`, tar.gz.
- `scripts/install.sh`: stop rejecting that pair. Update its tests if there are any (`grep -rn install.sh tests scripts .github`).
- README.md, README.zh-CN.md: Linux is x86_64 and ARM64, glibc 2.35+; 32-bit ARM still has none.

## Done when

`cargo test --workspace --locked`, `cargo +1.99.0 clippy --workspace --all-targets --locked -- -D warnings`, `cargo check --workspace --tests --target x86_64-pc-windows-msvc`, and in `vscode/`: `npm ci && npm test && npm run typecheck` all pass.
