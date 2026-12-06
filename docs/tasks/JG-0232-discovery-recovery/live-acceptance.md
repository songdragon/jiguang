# JG-0232 GLM-5.4 冻结 C2 真实验收

**2026-12-06 · 目录恢复通过，完整编码验收未通过**

在提交 `def5ebbecaa5e8a1c10c871fec9a16fea81913e3` 推送至远程 `main` 后运行。使用同一个已通过离线预检的 `baseline-v4` 驱动，SHA-256 为 `2ca9794692431bc68958ced82347c44a0044a0dfdab7077638ed88be97524c27`。冻结题面、源码、命令授权、沙箱和独立裁判沿用原清单。仅运行一次，预算为 ¥12、24 次模型请求、100 次工具调用、50 分钟。累计输入和输出上限分别为 1,080,000 和 120,000 token。 [同构建离线预检](evidence/c2-paid-preflight.json) · [逐请求用量、工具回执与阶段证据](evidence/c2-glm-live.json)

## 阶段结果

| 阶段 | 本轮观测 |
| --- | --- |
| 目录恢复 | 第 1–3 轮均传字符串 `"null"`，每次收到可恢复错误。第 4 轮改用 `list_files({"path":"crates"})` 并取得 70 条路径。这次真实运行没有尝试 `ls -la` |
| 源码读取 | 第 5 轮开始成功读取，首批含以第 1–400 行为范围的读取。共 18 次成功读取，覆盖 12 个文件。另有两次读取超出含首尾的 500 行限制 |
| 方案自动交接 | 第 11 轮首次提交方案，之后又提交 4 次。5 次均被拒绝，未派发 `plan_change` |
| 首笔有效修改 | 无写入，最终补丁 0 字节 |
| 写后验证 | 写入阶段未启动，`compile`、`format` 和工作区测试未运行 |
| 独立验收 | 原裁判返回 `empty_patch`，11 项行为测试未执行 |

上一轮真实验收在第 3 轮因未授权的 `ls -la` 停在 `NeedsInput`。本轮真实模型在收到目录错误后继续完成源码探索，并进入方案提交阶段。归档和 Fake 对 `ls -la` 恢复、自动交接及完整 C2 的验收单独记录。 [上轮真实结果](../JG-0231-problem-to-solution/live-retest.md) · [本轮离线发现恢复](evidence/c2-discovery-replay.json)

## 方案提交失败

| 轮次 | 核对结果 |
| --- | --- |
| 11 | `main.rs` 的读取回执和文件 SHA-256 都匹配。提交的 `Action::Status` 未出现在对应读取结果中 |
| 17 | `event.rs` 的读取回执和文件 SHA-256 都匹配。提交的 `Ledger::apply` 未出现在对应读取结果中 |
| 20 | 把 `entrypoint`、`paths`、`criterion_id` 等步骤字段放到了 `solution` 顶层 |
| 21 | 把 `approach`、`evidence` 和 `steps` 放进了 `solution.problem`，使方案顶层缺少这三项 |
| 22 | 在 `solution.evidence[8]` 加入了工具定义外的 `reading_note` |

后面三次均返回通用的 `Invalid parameters for submit_solution`，共实报 19,560 个输出 token。三次连续 `InvalidOutput` 用尽现有参数错误的重试次数，运行结束于 `Failed`。本轮停在有效方案提交前，两个登记验收仍缺失。 [现有失败重试规则](../../../crates/jiguang-core/src/run/failure.rs#L60)

## 用量与费用

| 指标 | 实际值 |
| --- | ---: |
| 已发送请求 / 完整终止回执 | 22 / 22 |
| 累计输入 token | 518,744 |
| 累计输出 token | 36,847 |
| 缓存读取 token，已计入输入 | 417,664 |
| 按完整回执折算的费用 | **¥2.675684 / ¥12.00** |
| 运行耗时 | 660.24 秒 |

请求均有完整用量回执，未超预算，没有未结算预留。本次只运行一次，未补跑。费用按官方输入、缓存命中和输出费率折算。 [智谱 API 定价](https://docs.bigmodel.cn/cn/guide/start/pricing)
