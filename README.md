<div align="center">

# dct

### A distributed platform for coding agents.

dct brings Claude, Codex, Qwen and other coding agents into one terminal, and links your
computers into one group. An agent can work on any of them; you watch them all from one board.

![Rust 1.80+](https://img.shields.io/badge/rust-1.80%2B-b7410e?style=flat-square)
![macOS · Linux · Windows](https://img.shields.io/badge/macOS%20·%20Linux%20·%20Windows-005f87?style=flat-square)
![version 0.2.26](https://img.shields.io/badge/version-0.2.26-444?style=flat-square)

[中文](README.zh-CN.md) · [All the docs](#documentation)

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

## What it does

- **One place for many agents.** Claude, Codex, Antigravity, OpenCode, Qwen Code, Kimi, GLM, DeepSeek and
  more. Missing ones get installed for you, and API keys live in one file.
  [Agents](docs/guide/en/agents.md)
- **Your computers work as a group.** Agents on different computers can message each other, and
  you can drive another computer's sessions from this one's board. Everything is encrypted on your
  computers; the relay can't read it. [Several computers](docs/guide/en/computers.md)
- **No more clicking "allow".** dct takes a hidden snapshot of your project before every turn. If
  an agent makes a mess, `u` puts it back.
  [Undo](docs/guide/en/sessions.md#it-never-asks-is-this-okay)
- **See who is busy and who needs you.** The board and the tile grid show what every session is
  doing. [The board](docs/guide/en/board.md)
- **Sessions outlive the terminal.** After a restart, agents that can resume, such as Claude,
  carry on the same conversation; the others leave a note first.
  [Restarting](docs/guide/en/sessions.md#restarting-without-losing-work)
- **You don't have to be at your desk.** Watch and type from a phone on the same Wi-Fi, get a
  Telegram message when a session finishes or fails, or give a class one read-only link.
  [Phone and live](docs/guide/en/phone-and-live.md)

## Install

**macOS · Linux**

```sh
curl -fsSL https://raw.githubusercontent.com/gaolei8888/dc-terminal/main/scripts/install.sh | sh
```

**Windows 10 / 11**, in PowerShell, no WSL needed:

```
irm https://raw.githubusercontent.com/gaolei8888/dc-terminal/main/scripts/install.ps1 | iex
```

Open a new terminal window, go to your project folder and type `dct`.

You need 8 GB of memory, or 16 GB to run many agents at once; each takes about 320 MB. System
versions, installing without GitHub access and building from source are in
[Install](docs/guide/en/install.md).

## Your first five minutes

1. Type `dct`, press `p`, pick a project, then pick an agent. If it isn't installed, dct installs it.
2. Tell it what you want done.
3. Press `F2` to go back to the board, and `n` to start another.
4. Not happy with the result? Select the session on the board and press `u` to undo its last turn.
5. Press `q` to leave. The sessions keep running; type `dct` to come back.

| On the board | |
|---|---|
| `Enter` / `F2` | open a session / back to the board |
| `n` / `N` | new session / new session, choosing the agent |
| `p` | start work in another project |
| `1`…`9` | jump to one of the nine most recently used projects |
| `g` | tile grid: every session on one screen |
| `u` / `d` | undo the last turn / see which files changed |
| `?` | all the keys |

## Link your other computers

```sh
dct login                       # first computer: sign in with your DC account
dct invite                      # first computer: get a 6-digit invite code
dct join 482913                 # new computer: join with that code
dct peers                       # who is in the group and what each has open
dct send Mac/#3 "run the tests" # message session 3 on the computer called Mac
dct task "fix the login page" -p my-app  # let dct pick a computer and do it there
dct tasks                       # where each task is and how far it got
```

First press `c` in dct on each computer and pair it with the same DC account.

To drive one computer from another, turn it on **at the computer being controlled**: press `l` and
pick "Allow my other computers to control this one". It is off by default, and no other computer
can turn it on for it.

`dct task` picks a computer that has the project and is free, opens a new session there, and tells
you when it is done or needs you. [How it chooses](docs/guide/en/computers.md#let-dct-pick-the-computer)

## What's new

- `dct task "<what to do>" -p <project>`: dct picks a computer, opens a session and follows the work.
- `dct peers` shows how busy each computer is: cores, free memory, load and GPU. Both computers
  need a version after 0.2.26.
- **Your quotas in one line**: the top of the board shows how much of Claude, Codex and others you
  have used and when each resets, and warns you before you run out.
  [Quotas](docs/guide/en/board.md#quotas)
- Rename a computer in the group: `dct peers rename <computer> <new name>`.
- `1`…`9` go to your most recently used projects instead of following the alphabet.
- **Google Antigravity works in dct**: status, dispatched tasks and quota.
- **Scrolling back no longer lags while an agent is working**, and looking at a busy Codex's history
  no longer makes it show as idle.
- After a restart, Codex reopens the latest conversation in its folder.
- A [VS Code extension](vscode/README.md): the board and your sessions inside the editor.
- `dct attach <n>` opens one session without the board.
- A Linux ARM64 package, starting with the next release.

## Before you use it

- **Agents run with every permission granted.** Changes inside the project folder can be undone;
  **changes outside it can't**.
- Two agents in the same project will fight over the same files. Different projects are fine.
- The addresses for Kimi, GLM, DeepSeek and Qwen API come from their public docs and haven't been
  fully tested with real accounts.

The rest is in [Things that will annoy you](docs/guide/en/pitfalls.md).

## Documentation

| | |
|---|---|
| [Install](docs/guide/en/install.md) | requirements, mirrors, building |
| [The board](docs/guide/en/board.md) | keys, picking a project, the tile grid |
| [Sessions](docs/guide/en/sessions.md) | undo, restart, kept sessions, automatic names |
| [Agents and colours](docs/guide/en/agents.md) | setting up each one, adding your own |
| [Several computers](docs/guide/en/computers.md) | joining, messages, remote control, your own relay |
| [Phone, Telegram and live](docs/guide/en/phone-and-live.md) | |
| [Browser and VS Code](docs/guide/en/browser-and-vscode.md) | |
| [Games and posting](docs/guide/en/automation.md) | Mac only, early |
| [Every command](docs/guide/en/commands.md) | |
| [Things that will annoy you](docs/guide/en/pitfalls.md) | and the rules for writing code here |

Working on this repository? Read [`docs/HANDOFF.md`](docs/HANDOFF.md) first. Design notes are in
[`docs/superpowers/specs/`](docs/superpowers/specs/).

## License

[MIT](LICENSE)
