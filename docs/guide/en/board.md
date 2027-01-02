# The board

[← Back to the README](../../../README.md)

The board shows projects with sessions. Find saved projects without sessions in the `p` project picker. When the board is empty, press `p` to choose a project and start.

Sessions from the same project sit together under a header that names the agents
that project is running (`claude×2 codex×1`) and whether any of them failed.

| | |
|---|---|
| `Tab` `Shift+Tab` | switch project, one keypress |
| `1`…`9` | go straight to one of the nine most recently used projects; the number is on its header |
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

### Quotas

The top line of the session list shows how much of each quota is used and when it resets:

```
Quota  Claude 82% resets 14:30 · Codex 4% resets Jan 7 · DeepSeek ¥36
```

- Percentages are what you have used; each provider shows its tightest limit. Prepaid ones show
  the balance, which has no reset time.
- DC's gateway doesn't give a reset time, so DC shows only a percentage or a balance.
- It turns yellow at 80% and red at 95%, with one reminder each, also on your phone if Telegram
  is connected.
- Numbers older than 30 minutes turn grey.
- Providers you haven't set up are left out. Narrow windows keep the tightest and shorten the
  rest to `+2`.
- The tile grid doesn't have this line; press `g` for the list.
- `dct quota` prints every detail.
- Antigravity shows the Gemini group's quota; the Claude / GPT group is not counted.
- GLM has no public way to check, and Claude's quota isn't available on Windows yet.
- dct never reads your Claude or Codex login, and never asks a model just to check a quota.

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
