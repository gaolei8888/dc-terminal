# Several computers

[← Back to the README](../../../README.md)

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
  `dct join 482913 --name work-pc`. To change it later, on any computer in the group:
  `dct peers rename work-pc office`.
- **How busy each one is**: `dct peers` prints cores, free memory and load under each computer, and
  the GPU if it has an NVIDIA one. Load is per core: 100% means every core has work. A computer
  whose dct is too old says it needs updating. After a long gap the first answer can be an old
  reading; run it again for a fresh one.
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

### Let dct pick the computer

```
dct task "change the login errors to Chinese, then run the tests" -p my-app
dct tasks                       # every task: where it is, how far it got
dct task show a1b2c3            # the full text and the result
dct task stop a1b2c3            # stop it, and the session opened for it
```

dct picks one computer in the group, opens a **new** session there and gives it the task.

- **The project** is the name of its folder. Without `-p` it is the project you are in.
- **Who can be picked**: a computer that can be reached, allows "Allow my other computers to control
  this one" (the computer you type on does not need it), has the project, has the agent installed
  and signed in, has nobody working in that project, and has at least 15% memory free.
- **Who is picked**: the one with the fewest working sessions, then the most free memory, then the
  lowest load, then this computer. The same situation always gives the same answer.
- **Narrow it down**: `--on <computer>`, `--gpu`, `--os macos|linux|windows`, `--agent <name>`.
  Without `--agent`, it is the agent last used in that project there, otherwise claude. Only claude
  and codex can be picked so far.
- **Everybody busy**: the task waits and dct looks again every minute. If waiting would not help,
  it fails at once and says why for each computer.
- **You are told once each** when it goes out, is done, fails, needs your answer, stops without
  reporting, or its computer cannot be reached: on the board, and on Telegram if you set it up. If a
  session ran `dct task`, the result is also typed into it.
- **Needs your answer** can be a question, a sign-in or "trust this folder" screen, or an error:
  open that session. About 10 idle minutes without a report is "stopped without reporting", never "done".
- **Never done twice**: a task that went out is not given to another computer, even when the first
  one cannot be reached, because it may still be working on it.
- The session is told not to push, merge or publish unless your text says so, and it cannot send
  out tasks itself. It stays open afterwards so that you can read its work.

### Give a task to a session you choose

`dct task <computer>/<session> "<what to do>"` hands work to a session that is already open and
follows it until there is a result.

- It starts when that session is free. The session hands it in with `dct done <id> "<result>"`, or
  `dct done <id> --failed "<why>"`, and the result is typed into the session that asked.
- If the other computer is offline, the task is kept and sent when it is back, for up to 7 days
  (this computer has to be on too).
- A session idle for 5 minutes without handing in is reminded once. Past `--timeout` (2 hours by
  default) the asking session is told.
- "Done" is what the other session reported; dct does not check it.

Both computers need a version after 0.2.26.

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

- the other computer offline → a message is not sent (you are told) and not held for later; tasks are;
- dct does not split a big task, or fetch a project onto a computer that does not have it;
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
