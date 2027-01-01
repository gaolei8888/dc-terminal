# Things that will annoy you

[← Back to the README](../../../README.md)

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

Only the nine most recently used projects get a number. For the others, use `Tab`.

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
- **More phone channels.** [Telegram is done](phone-and-live.md#telegram-tells-you-when-its-done)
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
