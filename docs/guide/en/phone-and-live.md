# Phone, Telegram and live

[← Back to the README](../../../README.md)

## On your phone

Settings has a "use your phone" switch. Turn it on and dct prints a QR code in
the terminal; scan it with a phone **on the same Wi-Fi** and you get your
sessions, each one's live screen, and a line to type into.

It is a page served by the daemon on your own network. Nothing goes to a server
— there isn't one — so this works with no internet at all, and stops working the
moment you leave the house. Out of the house, [Telegram](#telegram-tells-you-when-its-done)
reaches you instead. Opening this page itself from anywhere goes through a relay,
which is designed and partly written but not switched on: see
[`docs/superpowers/specs/2026-08-23-dc-terminal-srv-design.md`](../../../docs/superpowers/specs/2026-08-23-dc-terminal-srv-design.md).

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
[`docs/deploy-live-relay.md`](../../../docs/deploy-live-relay.md)) before starting dct.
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
  [`docs/deploy-live-relay.md`](../../../docs/deploy-live-relay.md): the reverse proxy must
  allow **`/live/*` and the public listing page `/`, and nothing else**. To enable
  "publish to a fixed address," the operator also issues and installs a publish
  key with `dct-srv key add`/`--publish-keys`.
