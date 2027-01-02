# Agents and colours

[← Back to the README](../../../README.md)

## Eleven agents, one door

Press `N` and you get all eleven, **including the ones that don't work on this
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
| Antigravity | Google's CLI; run `agy` once yourself to sign in and finish its setup | `agy` |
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

`ready_pattern` and `login_check`, both optional, let [`dct task`](computers.md#let-dct-pick-the-computer)
pick this agent. `ready_pattern` matches something that is on a new session's screen only when its
input box is there, and not on a sign-in or trust screen; without it the agent is never picked.
`login_check` is a command whose exit code 0 means signed in.

There's also `env` for environment variables, `secret` if your agent needs a key
from the user, and `install` for how to install it. Get the TOML wrong and the
picker tells you which file and which line.

</details>

<details>
<summary>Handing out machines: showing fewer than eleven</summary>

<br>

Eleven choices is a lot to put in front of someone on their first day, and most of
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

## Colours

`F6` inside a session, or the settings page, opens the same list of fourteen
colours for the title and bottom bars. Arrows recolour the bar live against the
real agent screen, `Enter` keeps it, `Esc` puts the old one back, and the choice
survives a restart.

Each one is a background/foreground pair of 256-colour indices, never a named
0–15 colour that a terminal theme could redefine, and a test computes the WCAG
contrast of every pair and refuses anything under 4.5:1. `NO_COLOR` forces the
rules-only theme.
