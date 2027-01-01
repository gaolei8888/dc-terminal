# 玩游戏和发内容（Mac）

[← 回到首页](../../../README.zh-CN.md)

## 让 AI 玩三消游戏（Mac）

在 iPhone 镜像里打开 Candy Crush 的一关，然后在 dct 的会话里对 AI 说「帮我玩一关 Candy Crush」。
dct 读棋盘、按规则选步、让 dco 划，每步不到一秒；每一步的棋盘、所有能走的步和选择都记在 `~/.dct/games/log/`。
也可以自己运行：`dct game play [--steps 20] [--dry-run]`。棋盘的位置写在 `~/.dct/games/candy-crush.toml`（没有这个文件就用内置的）。

加上 `--auto-next`，一局没过时它会自己点「Try again」「Play」重来；弹窗只关「Close」「Not now」「No thanks」这类安全的；
遇到要花钱、广告、生命用完、通关、不认识的画面就停下，什么都不点（`--tries` 限制重来的次数，默认 5，每次都会用掉一条生命）。
打赢以后不会自动进下一关：下一关的棋盘位置不一样，要等「自动认新棋盘」做好。

## 发到自媒体平台（Mac，早期）

**这里的东西还没在真屏幕上跑过。** 下面说的都是对着假 dco 测的；第一次试点（先 X，再 TikTok）要你在场。

**1. 文字先批一次。**
`dct campaign approve launch --param x.post_text="…" --param tiktok.video=/path/a.mp4`
在终端里把每个平台的文字给你看，你敲 `y`、再按指纹才存（`~/.dct/campaigns/launch.json`）。指纹签的是这些确切的文字：之后手改这个文件（或旧版本批的、没有签名的文件），`dct do` 都会拒绝（退出码 2），要重新批准。各平台的文字和开头那句不能相同。
`dct do` 只发这里批过的东西。

**2. 发。** `dct do "把发布文字发出去" --platform x --campaign launch`，要 dco 开着、平台的浏览器开着。
开着好几个浏览器窗口时它会列出来，你用 `--window <窗口号>` 指定。

- dcv 里有确认过的流程 `promote-<平台>-<post|video>`：交给 dco 重放。dco 找不到按钮时，dct 按下面同样的办法替它答；
  流程本身走不通了，dct 从那一步接着摸索，摸出来的写成新草稿，原来确认过的不动。`--preview` 停在发布那一步之前。
- 没有：dct 自己摸索。打开平台表里写的网址，把画面变成一道选择题，依次问 Jeff（把握过门槛才算）→ `[llm]` 的大模型
  （只发字，同一画面最多 2 次）→ 你（带一张编号图）。
- **遇到这些就停下交给你**：登录、二维码、验证码、手机验证、账号警告；这些画面上的字不发给任何模型。
  永远不点：关注、订阅、推广、升级、删除，动钱或撤不回的，以及平台自己列的禁点词。上限：40 步、10 分钟、连续 3 步画面没变。
- **每次点发布前都先问你。** 平台的发布按钮还没在真屏幕上核实过的（所有国内平台和小红书），每点一下都先问。
  `wechat_mp`（公众号）最后那下发布永远你自己点。
- 发出去以后，dct 把步骤写成流程草稿（连同它关掉的弹窗的规则）交给 dcv，自己绝不批准。dcv 不收，就让 `[llm]` 的大模型改，
  最多 3 轮。然后给你一张卡片，每一行都列出来；你说是 → 按指纹，批准只对卡片上那一版正文有效。
- 退出码：0 发了或试跑停下了；1 出错了（dco、dcv、批准那一步）；2 命令、配置、活动或窗口不对；3 停下了或你说不。
  `--json` 一行一个事件（`ask`、`confirm_publish`、`card`、`note`，最后是带 `exit` 的 `done` / `previewed` / `stopped` /
  `declined` / `error`），回答从标准输入读：`{"key": "e3"}`、`{"stop": true}` 或 `{"verdict": "yes"}`。

**它存下什么**（都是 0600，要发的文字写盘时换成 `{post_text}`，不存原文）：每次的步骤存在
`~/.dct/explore/runs/<编号>/trace.json`，连同给你看过的图（轨迹里也记下这次的结局）；每答一道题在 `~/.dct/explore/answers.jsonl` 留一行，留着以后训练 Jeff。这些行在运行结束时写下，每行记着谁答的（`by`：user / model / jeff）、发给 Jeff 的是哪几个选项（`shown`）、对应轨迹里哪一步（`step`）、这次的结局、这一下是不是确认离目标更近（`outcome`：good / bad / unknown），以及能不能当标准答案（`label`：用户的答案，和 `outcome` 为 good 的大模型答案；Jeff 自己的永远不算）。

**平台表**内置 16 行：x、tiktok、youtube、facebook、instagram、xiaohongshu、weibo、bilibili、zhihu、zhihu_article、douyin、
kuaishou、wechat_channels、toutiao、wechat_mp、baijiahao。没在真屏幕上核对过的字段都列在每行的 `unverified` 里，国内平台几乎全是。
在 `~/.dct/platforms.toml` 里改或加；同名的整行替换内置的。

**还没做的**：真屏幕试点；中间那一级换成更强的模型（等它的地址）；它依赖的 dcv、dco 改动在各自的仓库里做；
要点两下的发布（先「发布」、
再在确认框里点一次）：只有发布后的页面上不再有发布按钮，或者出现了核实过的「发出去了」字样，才算发出去。
X 的「发出去了」字样还没核实，它的首页也一直有「Post」按钮，所以在真机上核实之前，X 的真实运行点完第一下会一直挂着待定。
