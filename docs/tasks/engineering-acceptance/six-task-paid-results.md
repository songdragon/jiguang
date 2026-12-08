# 三模型六题同预算付费对照

独立补丁通过和运行结案分别计数。实报 token 直接求和自供应商回执，缺回执另计。

单次上限 26,000 累计 token。每个模型、题目与循环组合只分配一次 Run。

| 模型 | 循环 | 独立通过 | 完整交付 | 误报完成 | 输入 token | 输出 token | 缺回执 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| gpt-6.2-sol | jiguang | 0/6 | 0/6 | 0 | 74,420 | 1,888 | 0 |
| gpt-6.2-sol | minimal | 0/6 | 0/6 | 0 | 28,903 | 828 | 0 |
| deepseek-flash | jiguang | 0/6 | 0/6 | 0 | 125,182 | 3,267 | 0 |
| deepseek-flash | minimal | 0/6 | 0/6 | 0 | 77,099 | 1,522 | 0 |
| glm-5.4 | jiguang | 0/6 | 0/6 | 0 | 79,065 | 4,338 | 0 |
| glm-5.4 | minimal | 0/6 | 0/6 | 0 | 42,095 | 4,598 | 0 |

## 逐题结果

| 模型 | 题目 | 循环 | 运行终态 | 独立验收 | 实报输入 / 输出 | 缺回执 | 失败原因 |
| --- | --- | --- | --- | --- | ---: | ---: | --- |
| gpt-6.2-sol | bz-compact-status | jiguang | budget_exhausted | 失败 | 9,368 / 152 | 0 | Token budget has 16480 remaining. Required context is estimated at 20903 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| gpt-6.2-sol | bz-compact-status | minimal | budget_exhausted | 失败 | 8,883 / 278 | 0 | Full conversation is 50032 bytes, above the 32000-byte input cap.。补丁范围：empty patch |
| gpt-6.2-sol | bz-diff-parser-module | minimal | budget_exhausted | 失败 | 4,374 / 83 | 0 | Full conversation needs 28458 input tokens and at least 16 output tokens. 21543 remain.。补丁范围：empty patch |
| gpt-6.2-sol | bz-diff-parser-module | jiguang | budget_exhausted | 失败 | 9,402 / 163 | 0 | Token budget has 16435 remaining. Required context is estimated at 20906 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| gpt-6.2-sol | bz-porcelain-paths | minimal | budget_exhausted | 失败 | 4,370 / 87 | 0 | Full conversation needs 29415 input tokens and at least 16 output tokens. 21543 remain.。补丁范围：empty patch |
| gpt-6.2-sol | bz-porcelain-paths | jiguang | budget_exhausted | 失败 | 9,402 / 193 | 0 | Token budget has 16405 remaining. Required context is estimated at 20963 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| gpt-6.2-sol | jg-balanced-paths | minimal | budget_exhausted | 失败 | 1,450 / 107 | 0 | Full conversation is 32318 bytes, above the 32000-byte input cap.。补丁范围：empty patch |
| gpt-6.2-sol | jg-balanced-paths | jiguang | budget_exhausted | 失败 | 23,003 / 603 | 0 | Token budget has 2394 remaining. Required context is estimated at 3242 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| gpt-6.2-sol | jg-fake-script-decoder | jiguang | progress_stalled | 失败 | 10,784 / 331 | 0 | Repeated tool calls yielded the same observations.。补丁范围：empty patch |
| gpt-6.2-sol | jg-fake-script-decoder | minimal | budget_exhausted | 失败 | 8,405 / 180 | 0 | Full conversation needs 28267 input tokens and at least 16 output tokens. 17415 remain.。补丁范围：empty patch |
| gpt-6.2-sol | jg-oldest-tasks | jiguang | progress_stalled | 失败 | 12,461 / 446 | 0 | Repeated tool calls yielded the same observations.。补丁范围：empty patch |
| gpt-6.2-sol | jg-oldest-tasks | minimal | budget_exhausted | 失败 | 1,421 / 93 | 0 | Full conversation is 36446 bytes, above the 32000-byte input cap.。补丁范围：empty patch |
| deepseek-flash | bz-compact-status | jiguang | budget_exhausted | 失败 | 16,716 / 320 | 0 | Token budget has 8964 remaining. Required context is estimated at 8508 input tokens and needs 1024 output tokens.。补丁范围：empty patch |
| deepseek-flash | bz-compact-status | minimal | budget_exhausted | 失败 | 17,867 / 293 | 0 | Full conversation is 34024 bytes, above the 32000-byte input cap.。补丁范围：empty patch |
| deepseek-flash | bz-diff-parser-module | minimal | budget_exhausted | 失败 | 11,342 / 154 | 0 | Full conversation is 37149 bytes, above the 32000-byte input cap.。补丁范围：empty patch |
| deepseek-flash | bz-diff-parser-module | jiguang | budget_exhausted | 失败 | 23,465 / 427 | 0 | Token budget has 2108 remaining. Required context is estimated at 7193 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| deepseek-flash | bz-porcelain-paths | minimal | budget_exhausted | 失败 | 5,080 / 155 | 0 | Full conversation is 34130 bytes, above the 32000-byte input cap.。补丁范围：empty patch |
| deepseek-flash | bz-porcelain-paths | jiguang | progress_stalled | 失败 | 16,437 / 358 | 0 | Repeated tool calls yielded the same observations.。补丁范围：empty patch |
| deepseek-flash | jg-balanced-paths | minimal | budget_exhausted | 失败 | 12,860 / 271 | 0 | Full conversation needs 14266 input tokens and at least 16 output tokens. 12869 remain.。补丁范围：empty patch |
| deepseek-flash | jg-balanced-paths | jiguang | budget_exhausted | 失败 | 21,607 / 750 | 0 | Token budget has 3643 remaining. Required context is estimated at 3608 input tokens and needs 1024 output tokens.。补丁范围：empty patch |
| deepseek-flash | jg-fake-script-decoder | jiguang | budget_exhausted | 失败 | 24,010 / 779 | 0 | Token budget has 1211 remaining. Required context is estimated at 3151 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| deepseek-flash | jg-fake-script-decoder | minimal | budget_exhausted | 失败 | 12,480 / 346 | 0 | Full conversation needs 13639 input tokens and at least 16 output tokens. 13174 remain.。补丁范围：empty patch |
| deepseek-flash | jg-oldest-tasks | jiguang | progress_stalled | 失败 | 22,947 / 633 | 0 | Repeated tool calls yielded the same observations.。补丁范围：empty patch |
| deepseek-flash | jg-oldest-tasks | minimal | budget_exhausted | 失败 | 17,470 / 303 | 0 | Full conversation is 43749 bytes, above the 32000-byte input cap.。补丁范围：empty patch |
| glm-5.4 | bz-compact-status | jiguang | budget_exhausted | 失败 | 10,122 / 44 | 0 | Token budget has 15834 remaining. Required context is estimated at 20660 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| glm-5.4 | bz-compact-status | minimal | budget_exhausted | 失败 | 4,709 / 44 | 0 | Full conversation needs 22847 input tokens and at least 16 output tokens. 21247 remain.。补丁范围：empty patch |
| glm-5.4 | bz-diff-parser-module | minimal | budget_exhausted | 失败 | 4,730 / 35 | 0 | Full conversation needs 28246 input tokens and at least 16 output tokens. 21235 remain.。补丁范围：empty patch |
| glm-5.4 | bz-diff-parser-module | jiguang | budget_exhausted | 失败 | 10,160 / 70 | 0 | Token budget has 15770 remaining. Required context is estimated at 20663 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| glm-5.4 | bz-porcelain-paths | minimal | budget_exhausted | 失败 | 4,727 / 69 | 0 | Full conversation needs 29169 input tokens and at least 16 output tokens. 21204 remain.。补丁范围：empty patch |
| glm-5.4 | bz-porcelain-paths | jiguang | budget_exhausted | 失败 | 10,158 / 124 | 0 | Token budget has 15718 remaining. Required context is estimated at 20720 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| glm-5.4 | jg-balanced-paths | minimal | budget_exhausted | 失败 | 10,361 / 3,095 | 0 | Full conversation needs 16853 input tokens and at least 16 output tokens. 12544 remain.。补丁范围：empty patch |
| glm-5.4 | jg-balanced-paths | jiguang | budget_exhausted | 失败 | 21,326 / 2,019 | 0 | Token budget has 2655 remaining. Required context is estimated at 2835 input tokens and needs 16 output tokens.。项目测试失败。格式失败 |
| glm-5.4 | jg-fake-script-decoder | jiguang | budget_exhausted | 失败 | 23,115 / 2,049 | 0 | Token budget has 836 remaining. Required context is estimated at 2819 input tokens and needs 16 output tokens.。补丁范围：empty patch |
| glm-5.4 | jg-fake-script-decoder | minimal | needs_input | 失败 | 8,648 / 1,219 | 0 | Command approval required. Use resume --allow-command with this exact JSON argv: ["cargo","fmt","--all"]。项目测试失败。隐藏行为失败。格式失败。Clippy失败 |
| glm-5.4 | jg-oldest-tasks | jiguang | needs_input | 失败 | 4,184 / 32 | 0 | Command approval required. Use resume --allow-command with this exact JSON argv: ["ls"]。补丁范围：empty patch |
| glm-5.4 | jg-oldest-tasks | minimal | budget_exhausted | 失败 | 8,920 / 136 | 0 | Full conversation is 34522 bytes, above the 32000-byte input cap.。补丁范围：empty patch |
