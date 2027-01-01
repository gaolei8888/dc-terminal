# Browser and VS Code

[← Back to the README](../../../README.md)

## dct in a browser

Everything above assumes a machine that meets [the hardware
table](install.md#install). For the people it doesn't — an old laptop, a locked-down work
computer, a Chromebook, a tablet — [`container/`](../../../container/README.md) runs the
whole board on a server, and they open a link. Closing the browser leaves the
sessions running, same as closing a terminal.

- **`dct gate` is the door.** The link carries its key, trades it for a 30-day
  cookie on first open, and wipes it from the address bar. Anything arriving
  without the key gets the same refusal whatever path it asked for. It does not
  encrypt, so it binds to loopback unless you say `--bind`, and **must sit
  behind TLS** before anyone else can reach it.
- **Beside the terminal is a panel for what a terminal can't carry:** paste or
  upload images (preview, add a note, then insert them into the session), upload
  files into the project's `uploads/` folder where the agent can read them,
  download a file or the whole project as a ZIP. Behind the classroom server
  there's also a microphone button that turns what you say into text in the
  input line. Ending a practice never
  deletes the code.
- **For a class**, [`container/classroom/`](../../../container/classroom/README.md) is the
  teacher's console: add students by name, hand each one their own link, watch
  a student's terminal read-only or step in to help, and put a student's
  workspace live — publicly, if you choose.

Setup, the environment variables, and what gets worse in a container are all in
[`container/README.md`](../../../container/README.md).

## dct in VS Code

For people who would rather not leave the editor, [`vscode/`](../../../vscode/README.md) is a VS Code
extension: the board in the side bar, and each session opens in an editor tab where you can type,
copy, paste text and images, and click a path to open the file. It talks to the daemon on your own
machine, so closing VS Code does not stop a session. Phase 1 covers this machine's sessions only
(macOS; Linux best effort), with no Windows, several-computer view, settings or pairing. Install, key
routing and the acceptance checklist are in [`vscode/README.md`](../../../vscode/README.md).
