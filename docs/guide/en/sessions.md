# Sessions: undo, restart, kept

[← Back to the README](../../../README.md)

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
you](pitfalls.md#things-that-will-annoy-you) — **read that before you decide**, especially
what "accepts every permission" means outside the project directory.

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
4. **Agents that can't pick their conversation back up leave a note.** OpenCode can't.
   Codex and Antigravity can only reopen the latest conversation in a folder, so with several in one
   folder the others can't. Before the restart, dct asks them to
   write down what they were doing, how far they got and what's next. The note is kept in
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
conversation may not come back (Codex, OpenCode), the command says so first, so it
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
