# Games and posting (Mac)

[← Back to the README](../../../README.md)

## Let the AI play a match-3 game (Mac)

Open a Candy Crush level in iPhone Mirroring, then tell the AI in a dct session: "play a Candy Crush level for me".
dct reads the board, picks moves by its rules and has dco swipe them, under a second per move. For every move, the board,
every move that was possible and the choice are recorded in `~/.dct/games/log/`.
You can also run it yourself: `dct game play [--steps 20] [--dry-run]`. Where the board is on screen is written in `~/.dct/games/candy-crush.toml` (without that file, the built-in one is used).

Add `--auto-next` and, when a level is lost, it presses "Try again" and "Play" by itself to start over. For popups it only closes the safe ones, such as "Close", "Not now" and "No thanks".
It stops and presses nothing when it meets something that costs money, an ad, no lives left, a cleared level or a screen it does not know (`--tries` limits how many times it starts over, 5 by default; each try uses up one life).
After a win it does not go on to the next level by itself: the board sits in a different place on the next level, so that has to wait until "recognise a new board automatically" is built.

## Post to a social platform (Mac, early)

**Nothing here has run on a real screen yet.** Everything below is tested
against a fake dco; the first pilots (X, then TikTok) need you there.

**1. Approve the text once.**
`dct campaign approve launch --param x.post_text="…" --param tiktok.video=/path/a.mp4`
shows every platform's text in the terminal and saves it only when you type
`y` and then confirm with Touch ID (`~/.dct/campaigns/launch.json`). The
fingerprint signs the exact texts, so editing the file afterwards (or a file
from an older version, which has no signature) makes `dct do` refuse with exit 2
until you approve again. Each platform's text, and its opening
sentence, must differ from the others. `dct do` posts nothing else.

**2. Post it.** `dct do "post the launch text" --platform x --campaign launch`,
with dco running and the platform's browser open. Several browser windows open →
it lists them and you pass `--window <id>`.

- If dcv holds a confirmed procedure `promote-<platform>-<post|video>`, dco
  replays it. When dco can't find a button, dct answers for it the same way as
  below. When the procedure itself no longer works, dct carries on from that step
  and writes what it finds as a new draft; the confirmed one is left alone.
  `--preview` stops before the publish step.
- Otherwise dct works the page out: it opens the address in the platform table,
  turns the screen into a multiple-choice question, and asks Jeff (counted only
  above the threshold) → the `[llm]` model (text only, at most twice per screen)
  → you, with a numbered picture.
- **It stops and hands over** on login, QR-code, captcha, phone-verification and
  account-warning screens; that text goes to no model. It never taps follow,
  subscribe, promote, upgrade or delete, nothing that moves money or can't be
  undone, and nothing on the platform's own list. Limits: 40 steps, 10 minutes, 3 unchanged screens
  in a row.
- **It asks you before every publish tap.** Where a platform's publish button
  hasn't been checked on a real screen (all the Chinese platforms and
  xiaohongshu), it asks before every tap. On `wechat_mp` you always tap publish
  yourself.
- After a post goes out, dct writes the steps as a draft procedure (and rules
  for the popups it closed) into dcv, never approved by itself. If dcv refuses
  it, the `[llm]` model gets up to 3 tries to fix it. Then a card shows every
  line; yes → Touch ID, and the approval only holds for the exact text the card
  showed.
- Exit codes: 0 posted or previewed, 1 something broke (dco, dcv, the
  approval), 2 a wrong command, config, campaign or window, 3 stopped or you
  said no.
  `--json` prints one event per line (`ask`, `confirm_publish`, `card`, `note`,
  then `done` / `previewed` / `stopped` / `declined` / `error` with `exit`) and
  reads `{"key": "e3"}`, `{"stop": true}` or `{"verdict": "yes"}` from stdin.

**What it keeps** (all 0600, and the post text is written as `{post_text}`,
never the words): each run's steps in `~/.dct/explore/runs/<run>/trace.json`
with the pictures it showed you (the trace also records how the run ended),
and one line per answered question in `~/.dct/explore/answers.jsonl`, saved to
train Jeff later. The lines are written when the run ends; each says who
answered (`by`: user / model / jeff), which options Jeff was shown (`shown`),
which trace step it led to (`step`), how the run ended, whether the step was
confirmed to move closer to the goal (`outcome`: good / bad / unknown) and
whether it counts as a training label (`label`: user answers, and model
answers with outcome good; never Jeff's own).

**The platform table** has 16 built-in rows: x, tiktok, youtube, facebook,
instagram, xiaohongshu, weibo, bilibili, zhihu, zhihu_article, douyin, kuaishou,
wechat_channels, toutiao, wechat_mp, baijiahao. Fields nobody has checked on a
real screen are listed in each row's `unverified`; for the Chinese rows that is
nearly everything. Fix or add rows in `~/.dct/platforms.toml`; a row with the
same name replaces the built-in one.

**Not done yet:** the real-screen pilots; a stronger model for the middle step
(waiting for its address); dcv and dco changes it depends on, built in their own
repositories; and a
publish that takes two taps (Post, then a confirm dialog) counts as posted only
once the new screen has no publish button left or shows a verified "posted" text.
On X that text is still unverified and the home page keeps a Post button, so a
real X run stays pending after the first tap until the text is verified on a real
machine.
