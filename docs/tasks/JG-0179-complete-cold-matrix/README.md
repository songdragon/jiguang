# JG-0179 完成统一冷启动矩阵和分页回归复核

[任务索引](../README.md) · [搜索冷启动](../JG-0177-scoped-regression-and-search-matrix/README.md) · [搜索回归终审](../JG-0178-repair-verified-search/README.md)

## 目标与验收

- [x] 在搜索试验的同一冻结构建、模型绑定、预算与题面版本上补齐三模型分页冷启动，复用并校验两款桌面应用的证据。
- [x] 使用相同故障检验 GPT 分页新旧回归的能力，并用已归档的 Antigravity 和 ZCode 故障注入作对照。
- [x] 复现 Flash 存储层首写停滞，调整分阶段提示与只读证据。续作沿用原账本，记录存储、CLI、编译与行为。
- [ ] 继续完成 Flash 和 GLM 剩余交付，达到桌面基准的端到端独立水平。待能核对 ZCode 项目路径后清理测试项目。

## 六例冷启动对照

搜索和分页均使用 `87ab54a` 的同一个二进制。三模型各自使用原模型绑定，自每道干净 Git 树起步。每题上限 26,000 token、32 次模型请求、46 次工具，启用机器审查。相同构建和设置通过两份清单的哈希、预算与模型参数交叉验证。 [分页清单](evidence/cold-events/manifest.json) · [分页原始结果](evidence/cold-events/matrix.json) · [合并结果](evidence/unified-cold.json)

| 候选 | 搜索独立验收 | 分页独立验收 | 两道冷启动实报 token |
| --- | --- | --- | ---: |
| 吉光 · GPT-6.2 Sol | 通过 | 通过 | 43,735 |
| 吉光 · DeepSeek Flash | 未通过 | 未通过 | 28,436 |
| 吉光 · GLM-5.4 | 未通过 | 未通过 | 48,667 |
| Antigravity · 已归档 | 通过 | 通过 | 账本口径不可比 |
| ZCode · 已归档 | 未通过 | 通过 | 账本口径不可比 |

合计六例冷启动实报 120,838 token，其中此次新增分页三例 56,493。冷启动的两份 GPT 补丁均为独立 6/6，机器均因剩余预算小于终审所需而结算 `BudgetExhausted`。Flash 分页提出需要确认存储到 CLI 的分工，GLM 分页反复读取后预算耗尽，两者都未写入。 [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 分页后续验证

### GPT 回归

把同一个 Task 的分页故障注入三份已独立通过的候选。故障会让 Run 过滤只接受第一个 Run。Antigravity 和 ZCode 的原回归均可检测故障。本次 GPT 冷启动回归把第二个 Run 建在另一 Task，未检出故障。第一次受限续作仍需要确切的 Fake 续作命令与事件形状。运行时向识别到的 CLI 事件测试补充现有紧凑夹具，提供 Task ID、续作参数和 `run_started` 形状。随后模型写出仅修改命名回归的补丁。新版回归在独立验收仍为 6/6 的同时，拒绝了同一个注入故障。 [原回归反例](evidence/gpt-mutant-before/result.json) · [修复意见](evidence/gpt-followup/gpt-paging-finding.txt) · [新回归反例](evidence/gpt-mutant-after/result.json) · [强化后的评分](evidence/gpt-followup/grade.json)

第一次完整终审的预检估算接近 20,900 输入 token，未发出请求。完整终审现在复用同任务、同模型的局部编辑回执，并对超出已观察范围的请求增量按字节上限预留。离线回放保留 12,666 字节的完整 diff 和五项登记检查，输入预留 7,936。真实终审使用 5,356 token，在同一已评分补丁上得到 `Completed`。 [完整审查账本](evidence/gpt-followup/events.jsonl) · [审查日志](evidence/gpt-followup/gpt-paging-calibrated-review.log)

### Flash 写入与行为

旧提示同时要求存储阶段带上新方法的调用方和留到后续接线，真实请求因此暂停。调整为允许先实现可编译公开方法，在后续请求读取实际签名。第一次续作仍要求查看调用方。下一构建在同一个失败快照把已观察的调用函数作为有界只读来源，保留完整的可编辑存储源码及同一版本。离线回放检查了分工、只读调用方、当前版本和唯一可编辑路径。 [离线回放](evidence/replay.json)

实际续作先写好存储方法，再写入参数声明和分发。诊断揭示调用方已传两个新参数，而 handler 未接收。一次定向续作补齐后，编译与公开行为通过。最新候选仍有格式差异，严格 Clippy 报 handler 有九个参数，回归尚未落盘。 [续作账本](evidence/flash-followup/events.jsonl) · [补丁](evidence/flash-followup/candidate.diff) · [行为](evidence/flash-followup/flash-behavior.log) · [严格质量](evidence/flash-followup/flash-quality.log)

## 合并复盘

Antigravity 的写后质量建议适用于 Flash 已通过公开行为的阶段，下一次需要在同快照尽早复用编译与九参数诊断。ZCode 的上下文建议适用于存储首写。读取已完成时，检查当前请求是否仍携带完成编辑所需的具体调用点，并清楚表达阶段间的依赖。GLM 的反复读取与预算耗尽保留为独立首写问题。分页这轮反例还显示，下一轮对照应把故障注入结果和独立正向评分同时列出。 [Antigravity 复盘](../JG-0073-blind-self-development/evidence/discussion-antigravity.md) · [ZCode 复盘](../JG-0073-blind-self-development/evidence/discussion-zcode.md)

本轮共实报 **84,308 token**，其中分页冷启动 56,493，GPT 续作 13,908，Flash 续作 13,907。最终构建通过格式检查、严格 Clippy、270 项 Rust 测试、20 项 Fake 任务和 8 个 Messages 签名前缀场景。四项 Fake 中断均恢复。重新调出 ZCode 后窗口查询仍为 0，临时项目尚待核对与清理。
