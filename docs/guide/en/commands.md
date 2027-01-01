# Commands

[← Back to the README](../../../README.md)

`dct` on its own opens the board and starts the daemon if it isn't running.
Everything else:

| | |
|---|---|
| `dct ps` | list the sessions running in the background |
| `dct stop <n>…` / `--all` | stop sessions, giving them time to wind down |
| `dct kill <n>…` / `--all` | kill sessions outright |
| `dct prune` | clear stopped sessions off the list (rarely needed: a session that stops, or whose agent exits, leaves the list on its own) |
| `dct restart` | swap in the current binary as the daemon — waits for sessions to finish, then brings them back (`-y` skips the question, `--cancel` calls it off; see [above](sessions.md#restarting-without-losing-work)) |
| `dct install <name>` | install an agent — `claude`, `codex`, `qwen`, `opencode` — or `git` |
| `dct llm check` | actually call the `[llm]` connection in your config once, and say whether it works |
| `dct judge [file]` / `--probe` | ask the `[judge]` backend (Jeff's `jeff-serve`) one multiple-choice question in Jev format and print each option's probability; `--probe` sends a fixed question to see if it answers. Exit 0 answered, 1 not configured or backend error, 2 the question is wrong |
| `dct judge up` / `down` / `status [--json]` | start, stop (only what dct started) or inspect the local judge server; see [Running the local judge](#running-the-local-judge) |
| `dct answer --json` | read one multiple-choice request (JSON: `state`, `options`, optional `allow` / `forbid` / `picture`) on stdin and write one JSON line: Jeff, then the `[llm]` model, then "needs you" (nothing pops up). A **danger gate** stops a pick whose label is outward, irreversible or money (see [The danger gate](#the-danger-gate-dct-answer)). Exit 0 answered or needs you, 1 config unreadable or invalid, 2 bad request |
| `dct campaign approve <name> --param <platform>.<param>=<value>…` | approve one campaign's text for every platform at once, in the terminal, by you (refuses when stdin isn't a terminal), then confirm with Touch ID, which signs the exact texts; texts (and their opening sentences) must differ per platform |
| `dct do "<goal>" --platform <p> --campaign <name> [--window <id>] [--preview] [--json]` | post a campaign's approved text to one platform through dco (Mac only): replay the confirmed procedure if there is one, otherwise work the page out, write a draft procedure and show you a card to confirm with Touch ID. Asks before every publish tap. See [Post to a social platform](automation.md#post-to-a-social-platform-mac-early) |
| `dct daemon` | run only the daemon, no board |
| `dct gate` | the door in front of [dct in a browser](browser-and-vscode.md#dct-in-a-browser) |
| `dct status [--json]` | whether dct is running and how many sessions are busy |
| `dct quota [--json]` | how much of each quota is used, when it resets, and why one can't be read; see [Quotas](board.md#quotas) |
| `dct attach <n>` | open just this session, without the board |
| `dct login` / `invite` / `join <code>` | sign in to several computers, make an invite, join; see [Several computers](computers.md) |
| `dct peers` | the computers in the group, how busy each is, and its sessions |
| `dct peers rename <computer> <new name>` / `remove <computer>` | rename one / take it out of the group |
| `dct send <computer>/<session> "<text>"` | message another session; the session can be `#id` |
| `dct task "<what to do>" [-p <project>] [--on <computer>] [--gpu] [--os macos\|linux\|windows] [--agent <name>] [--timeout 2h]` | dct picks a computer and opens a session there to do it; see [Let dct pick the computer](computers.md#let-dct-pick-the-computer) |
| `dct task <computer>/<session> "<what to do>" [--timeout 2h]` | hand the work to one session and follow it; with no text it reads standard input |
| `dct tasks` / `dct task show <id>` / `dct task stop <id>` | every task and how far it got / one in full / stop one |
| `dct done <id> "<result>"` / `dct done <id> --failed "<why>"` | typed by the session doing the work, to hand it in |
| `dct board login` / `logout` / `status` / `post <channel> [text]` | connect to board.metaclue.net: when someone mentions a session here, the message goes into it |
| `dct game …` / `dct voice` | play match-3 games, talk to the octopus (Mac only, needs dco) |
| `dct --version` / `--help` | which version you have / every command |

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
