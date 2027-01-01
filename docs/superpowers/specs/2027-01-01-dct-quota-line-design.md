# 看板上的一行额度 —— 设计

日期：2027-01-01　状态：用户已同意（「重置时间要做出来」）

## 样子

看板最上面一行（标题之下、列表之上），不用按键：

    额度  Claude 82% 14:30重置 · Codex 4% 1/7重置 · DC 12% 明天重置 · DeepSeek ¥36

- 百分比是**已经用掉的**。一家有几个窗口（5 小时、本周）时，只写用得最多的那个，重置时间是**同一个**窗口的。
- **重置时间每家一直写**，不等快用完。今天写 `14:30重置`，明天写 `明天重置`，再远写 `1/7重置`（本地时区）。余额没有重置时间，不写；来源没给的也不写，不猜。
- 80% 起黄，95% 起红。数字超过 30 分钟没更新变灰（灰压过黄红）。
- 窗口的重置时间已经过了而还没有新读数：写「已重置」，不再写旧百分比。
- 没配置的、从没读到过的不占位置；一家都没有，这一行不出现、不占高度。
- 窄窗口：按紧张程度留，放不下的收成 `+2`；按整项收，不截半个字。中文按两格算宽。
- 英文界面走现有 i18n。

`dct quota` 打印全部细节：每个窗口、重置时间、几分钟前读的、查不到的原因。`--json` 给程序读。

## 数从哪来

**规则写在 profile 的 TOML 里（新的 `[quota]` 段），代码里不许按 profile 名字分支。** 三种来源：

1. `statusline`（claude）：dct 开会话时加 `--settings '{"statusLine":…}'`，指向 `dct quota-hook <profile>`。
   2026-12 的 Claude Code 2.1.358 实测：`--settings` 盖过用户自己的 statusLine；第一次回答之后 stdin 的 JSON 里有
   `rate_limits.five_hour` / `seven_day`，各带 `used_percentage`（0–100）和 `resets_at`（unix 秒）。
   每个窗口都可能缺。hook 只取 `rate_limits` 存盘（别的字段有路径和会话名，不存），
   然后**照原样**跑用户自己的 statusLine 命令，同一份 stdin，输出和退出码原样交回，用户看到的底栏不变。
   用户没配 statusLine 时什么都不打印。存盘失败不能影响底栏。不能递归调用自己。
   用户自己的 settings 文件**只读不写**。Windows 先不接（命令要过 shell，没测过）。
   只有 claude 本家用它；同样跑 claude 程序的 deepseek / glm / kimi 不用。
2. `jsonl`（codex）：`~/.codex/sessions/**/*.jsonl` 里最新的 `rate_limits`：
   `primary` / `secondary`（可能是 null），字段 `used_percent`、`window_minutes`、`resets_at`。
   只从最近改过的几个文件尾部读，不整份读。读数时间用那一行自己的时间戳。尊重 `CODEX_HOME`。
3. `http`：带这一家自己的密钥发 GET，按 TOML 里的 JSON 路径取数。
   - DeepSeek `https://api.deepseek.com/user/balance`，Kimi `https://api.moonshot.cn/v1/users/me/balance`：
     字段名以官方文档为准，实现时查，不猜。
   - DC 网关：看 `/Users/lei/work/dc/dc_llm/admin-proxy/app/routes_public.py` 的 `/v1/key`（budget、credit_balance）。
     没有上限就不写百分比。
   - GLM：没有官方文档，不接；`dct quota` 里写「查不到」。
   密钥只发给它自己的域名，只走 https，不跟随跳到别的域名的跳转，不进日志、不进报错。
   配了密钥才查；10 分钟一次，失败就退避；401 就停到密钥变了为止。

**绝不读 Claude / Codex 的登录凭据，绝不为了查额度去问模型。**

守护进程后台线程读，不占主锁；最近一次的结果存 `~/.dct/quota.json`（0600，原子写），重启后先显示旧的（带时间）。

## 提醒

同一个窗口（按来源 + 窗口 + 重置时间认）到 80%、95% 各提醒一次，走现有的底栏提示和 Telegram；守护进程重启后不重复。
一次跳过两档只提醒高的那档。余额先不提醒（各家单位不同）。第一次装上时已经超过的，照提醒一次。

## 协议

加一对请求 / 回答，`PROTOCOL_VERSION` 30 → 31；`src/proto.rs`、`vscode/src/protocol.ts`、`vscode/test/fakeDaemon.ts` 一起改。
额度里带上电脑名的位置先留好（`Option`），但这一版只做本机。

## 不做

把组里各台电脑合到一起（第二步）；按额度挑电脑；GLM；历史曲线。
