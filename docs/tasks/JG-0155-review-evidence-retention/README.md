# JG-0155 在审查收缩后保留刚读取的证据

[任务索引](../README.md) · [实际分页续作](../JG-0154-review-finding-continuation/README.md#三模型检查点续作) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

GPT 自主补齐了同一任务包含两次运行的回归。候选通过五项登记检查和独立评分。最后一轮审查收缩为只读判断后，再次索要刚读取的两段参考和 CLI 接线差异。

## 目标与验收

- [x] 在同一候选、同一快照和同一 11,943 token 余额上回放旧逻辑。旧请求保留了写前失败记录，缺少两段参考及 `main.rs` 的改动。
- [x] 保留各文件的增删行、同一快照上的两段参考、写前失败和写后验收记录。离线覆盖补齐后接受、拒绝结案、工作区变化、读取截断和余额不足。
- [x] 使用同一份补丁进行真实只读复核，记录每次预留、实报用量和终局。独立评分通过相同补丁哈希复用，桌面基准沿用归档。

## 设计与验证

结构化审查修复完成后，记录修复前使用的最多两段支持读取。每次组装复核请求时，从最后一次可能修改工作区的事件之后找相同的完整读取。用 Git 文件头、hunk 头和全部增删行呈现差异，省略未修改的 diff 上下文。原任务、规则和写前失败记录随请求保留。每次结案仍需要通过同一快照的登记检查。

审查载荷复用当前任务、模型绑定和版本的已计量编辑样本。超出常规比较范围的字节按额外一 byte 一 token 预留，超过样本长度上限时回退到适配器的保守估算。离线回放在 11,943 token 余额上完成全部原始增删行的校验。审查途中工作区变化返回 `Blocked`，余额不足返回 `BudgetExhausted`。 [离线回放](evidence/review-replay.json) · [复现脚本](evidence/replay.py)

| GPT-6.2 Sol 只读复核 | 实报输入 | 实报输出 | 终局 |
| --- | ---: | ---: | --- |
| 补齐源码和改动 | 5,327 | 423 | `NeedsInput`，要求写前行为检查结果 |
| 同时保留写前行为失败 | 5,398 | 181 | `Completed` |

两次共实报 11,329 token，工具调用均为零，补丁哈希与原独立评分一致。成功复核确认了 CLI 默认任务和 JSON Lines 输出保持原有行为、SQLite 先过滤后分页、超出 SQLite 有符号范围的游标，以及同一任务第二次运行的回归。独立验收 6/6，错误实现反例被新增回归拦截。 [官方回执](evidence/official-reviews.json) · [完成事件](evidence/official-review-events.jsonl) · [独立评分](../JG-0154-review-finding-continuation/evidence/support-official/gpt/grade.json) · [反例](../JG-0154-review-finding-continuation/evidence/gpt-mutation.json)

格式、严格 Clippy 和 247 项 Rust 测试通过。离线固定题 20/20，写后中断恢复 4/4，误报完成为零。签名 Messages 前缀的八个恢复与拒绝场景均通过。
