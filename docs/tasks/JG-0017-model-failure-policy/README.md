# JG-0017 收敛模型调用失败决策

[任务索引](../README.md) · [上轮重构](../JG-0016-runtime-complexity/README.md) · [当前循环](../../../crates/jiguang-core/src/run.rs#L367)

## 背景与原因

截至 `fe3e366`，`run::drive` 的圈复杂度为 34。一次模型调用结束后，
同一个分支同时决定是否重试、缩减输入多少、如何等待、下轮提示和最终运行状态。
这些规则难以脱离事件存储、工具和时钟单独验证。把失败决策抽出来，可以保留
主循环可走读的调用顺序，并用固定输入覆盖失败与恢复的边界。

## 目标与验收

- [x] 主循环仍能按顺序读出准备请求、发起调用、校验回复、记录并结算用量、检查硬预算、处理回复。
- [x] 同一输入产生相同的尝试次数、输入上限、反馈、结果及原因。对重试、缩减、取消和拒绝回放跑离线回归。
- [x] 事件顺序、错误分类、报告原因及已记录用量兼容 `fe3e366`。用相同口径比较 `drive` 和受影响范围的决策点。

## 设计

### 职责与接口

在 `jiguang-core` 的私有模块 `run/failure.rs` 增加一个纯决策函数
`decide_model_failure` 和一个动作枚举。函数接收调用后经校验并已结算的 `ModelError`（按值）、
当前和初始输入字节上限、已用模型失败重试次数，以及 Profile 的无效输出提示。
穷举匹配 `ModelErrorKind`，让新增错误种类时必须明确决定其行为。

| 动作 | 数据 | `drive` 如何应用 |
| --- | --- | --- |
| `ShrinkInput` | 下轮输入字节上限 | 更新上限，回循环入口 |
| `Retry` | 下轮重试计数、名义退避时长、反馈 | 更新计数和反馈，按截止时间截断等待，回循环入口 |
| `Stop` | 现有 `RunOutcome` 和原因 | 从 `drive` 返回，交由 `run_task` 结算 |

`drive` 持有可变状态、模型、工具、账本及取消句柄，正常路径仍在入口按业务顺序展开。
完成验收的 `completion_retries` 独立计数，协议适配、工具批次和工作区恢复沿用现有流程。

### 失败决策表

| 已结算后的模型失败 | 决定 | 对下轮的影响 |
| --- | --- | --- |
| `Cancelled` | `Cancelled`，保留原错误消息 | 结束 |
| `ReplayUnavailable` | `Blocked`，保留原错误消息 | 结束 |
| `ContextLimit`，当前输入上限等于初值 | 字节上限整除 2 | 当即进入下一轮，保留重试次数和已有反馈 |
| `ContextLimit`，上限已缩小 | `Blocked`，原因带 `context_limit: ` | 结束 |
| `Retryable`、`InvalidOutput`、`Timeout`，已重试少于 2 次 | 重试次数加一，名义退避 250 / 500 ms | 反馈为 `Previous model attempt failed: {message}`；仅 `InvalidOutput` 在末尾追加 Profile 原提示 |
| 上述可重试类已触及上限，或 `Permanent` | `Failed`，保留原错误消息 | 结束 |

### 事件顺序与状态边界

1. **准备请求。** `prepare_request` 保留本地字节和 token 限额、签名前缀保护与编码错误处理。
   `model.prepare` 返回 `ReplayUnavailable` 时为 `Blocked`，其它错误为 `Failed`。
   调用前终止时没有本轮的 `ModelStarted` 或 `ModelFinished`。
   服务端首次返回上下文超限时仍可缩减上限，下一轮由请求准备判断带签名前缀的内容是否放得下。
   已通过验收且无待恢复历史时，原有的仅完成判定请求分支仍可用。
   [请求准备](../../../crates/jiguang-core/src/run/request.rs#L101) · [请求缩减规则](../../../crates/jiguang-core/src/context.rs#L85)
2. **执行并结算。** 持久化并通知 `ModelStarted` 后调用模型。取消与请求超时同时可用时，
   保留现有的取消优先。`validate_reply` 在 `ModelFinished` 前把无效回复转成携带原用量的
   `InvalidOutput`。持久化 `ModelFinished` 时，账本优先结算报告用量，缺失时消费预留量并
   增加未计量次数。只有 `error: None` 才清掉恢复起点。
   [调用顺序](../../../crates/jiguang-core/src/run.rs#L367) · [账本结算](../../../crates/jiguang-core/src/event.rs#L272)
3. **检查硬超限，再消费结果。** 已计用量大于 token 上限时，`drive` 直接返回 `BudgetExhausted`，
   对有效回复和错误均适用。相等时继续分派本轮结果，后续按循环入口或工具批次的余量门槛判断。
   预算内的有效回复在处理 `ModelTurn` 前清零模型失败计数，包括随后被验收拒绝的 `Finish`。
   缩减后的输入上限持续到本次 Run 结束。反馈仍按原路径处理，例如工具批次顺利推进后清除。
   失败则按决策表推进。
   [硬预算与失败分派](../../../crates/jiguang-core/src/run.rs#L399) · [工具批次的余量门槛](../../../crates/jiguang-core/src/run.rs#L689)
4. **回循环入口或结算终局。** 退避因取消或等待完成而结束时都回循环入口，由入口检查取消、
   截止时间、步数及至少 16 个 token 的余量。最后一步收到仍有重试额度的错误时，会在入口变为
   `BudgetExhausted`。同一位置的 `Permanent` 或已耗尽重试额度的错误直接返回 `Failed`。
   `run_task` 写 `RunSettled` 前仍检查取消和截止时间，只覆盖与其不同的结果及原因。
   [循环入口](../../../crates/jiguang-core/src/run.rs#L298) · [最终结算](../../../crates/jiguang-core/src/run.rs#L178)

## 开发与验证计划

先把特征测试跑在 `fe3e366` 的生产逻辑上，再抽取决策函数。核心集成用例使用同一个脚本化
`ModelAdapter` 记录请求和事件，统一检查模型调用次数、终局及原因。决策表另用单元测试锁定
退避值和精确反馈。等待相关的测试采用可控时钟或事件同步，以调用次数和结算事件为断言。

| 离线用例 | 预期判据 |
| --- | --- |
| `ContextLimit → 有效工具回复 → ContextLimit` | 首次缩减，有效回复后保留缩减上限，第二次报 `Blocked` 和 `context_limit: …` |
| `Retryable → ContextLimit → Retryable → Retryable` | 缩减不增加失败计数且保留反馈，退避仍为 250、500 ms，第四次以原错误 `Failed` |
| `Retryable → InvalidOutput → 被验收拒绝的 Finish → Timeout → Retryable → Retryable` | 记录一次 `CompletionEvaluated`，随后有两次新的重试机会，第六次 `Failed`，Profile 提示仅出现在 `InvalidOutput` 的重试反馈 |
| 非法工具回复带已报告用量；失败缺用量但有预留 | 前者以 `InvalidOutput` 记录原用量并保留恢复起点，后者增加预留结算与未计量次数 |
| 100 token 预算下有效工具回复或错误各报告 110 | 先记录 `ModelFinished`，随后报硬超限 10，两者均无 `ToolBatchAccepted` 或下次模型调用 |
| 100 token 预算下有效工具回复或 `Permanent` 各报告 100 | 工具回复先接纳批次，随后因余量不足跳过，出现 `ToolBatchAccepted → ToolBatchSkipped`，无 `ToolStarted`。永久错误保留 `Failed` 及原原因。两种情况的超限量均为 0 |
| 100 token 预算下预留 90，`Retryable` 未报告用量 | 估算量 90、未计量次数 1、超限量 0。退避后在循环入口报预算耗尽，无下次调用 |
| 调用中取消与退避中取消 | 两者都仅有一对模型事件。前者在 `ModelFinished` 记录 `Cancelled`，终局消息为 `Model request cancelled.`。后者保留已记录的模型错误，终局消息为 `Run cancelled.` |
| 退避到达截止时间，或最后一次模型调用挂起至 Run 截止时间 | 前者回入口报告预算耗尽。后者保留 `ModelFinished` 的 `Timeout` 与预留结算。若已用完模型失败重试额度，`drive` 返回的 `Failed` 在 `run_task` 中结算为 `BudgetExhausted` |
| 最后一步收到仍可重试的 `Retryable`、`Permanent` 或 `ReplayUnavailable` | 分别为 `BudgetExhausted`、`Failed`、`Blocked`，记录本轮模型结束事件。另用三次连续 `Retryable` 验证第三次即使恰好用完步数仍以 `Failed` 结束 |
| 本地 `prepare` 返回 `ContextLimit` 或 `ReplayUnavailable`，以及调用返回 `ReplayUnavailable` | 本地路径分别为 `Failed` 和 `Blocked`，零模型尝试。调用路径为 `Blocked` 并有一对模型事件 |
| 有待验收项，签名历史下服务端首次超限，减半后前缀放不下 | 下一次请求准备时以签名前缀原文 `Blocked`，无新的模型尝试事件 |

用量用例应显式设置估算和输出预留，默认脚本适配器可能不产生预留。
`ModelStarted.input_bytes` 记录的是实际请求长度。缩减用例应构造需要删减的历史，
让第二轮请求长度和内容能区分是否真的受新上限约束。
消息断言核对用户可见的原文。循环入口的预算消息为
`Run time, model request or token budget exhausted.`，硬超限为
`Reported usage exceeded the token budget by {n}.`。终局被截止时间覆盖时使用
`Run time budget exhausted.`，已记录的模型超时消息仍为 `Model request timed out.`。

随后运行锁定格式检查、Clippy、workspace 测试、20 个离线任务及 JG-0016 的本地协议夹具。
对两份构建比较尝试次数、事件次序、结算量、工具次数和终局，忽略每次生成的 ID 与时间戳。
遵循 [圈复杂度口径](../JG-0016-runtime-complexity/README.md#验证与结果) 同时报 `drive`、
决策函数及受影响函数的决策点总数。

## 过程与取舍

- **Antigravity** 建议用一个穷举的纯函数和三种动作，补齐缩减后的输入上限、
  退避回循环入口、签名前缀以及恢复证据的状态边界。采纳 `run/failure.rs` 命名，
  保留原有的输入上限相等判断。额外加正数检查会改变零字节上限这一核心接口边界，
  如需调整应单独定义行为。
- **ZCode** 建议补上成功回复也受硬超限约束、恰好用完预算、被验收拒绝的
  `Finish` 也会重置失败计数，以及调用内取消和退避取消的原文差异。都已写入用例。
  源码复核后修正了其中一个边界预期。有效工具回复刚好耗尽 token 时会先接纳批次，
  再由执行器记录跳过，实际调用次数为零。
- **实现**先在 `fe3e366` 的生产逻辑上通过 11 个行为用例，再抽取决策函数，新增 3 个纯函数单测。
  计数和反馈由 `drive` 应用动作时更新。测试使用 Tokio 已有的 dev-only `test-util` 功能冻结时钟，
  可以直接断言 250 / 500 ms 退避以及取消、截止时间的先后效果。
  [失败决策](../../../crates/jiguang-core/src/run/failure.rs#L24) · [行为用例](../../../crates/jiguang-core/tests/completion_flow/model_failures.rs)

## 验证与结果

在 macOS 上使用 Rust 1.95。运行 `cargo fmt --all -- --check`、
`cargo clippy --workspace --all-targets --locked --offline` 和
`cargo test --workspace --locked --offline`，全部通过。Workspace 测试 75 项，包含 14 个新增用例。

| 验证项 | 重构前后对照 |
| --- | --- |
| `evals/run.py` | 两版 20 题全部通过，均为零误报完成，4 次中断均恢复。逐项对照通过状态、终局和调用次数 |
| `evals/recover.py`（Responses） | 3 个本地场景回执一致 |
| `evals/recover.py --fixture-protocol messages --fixture-anthropic-prefix` | 8 个本地场景回执一致 |
| 持久化事件 | 8 个有事件流的协议场景共 194 条事件，顺序、请求字节数、错误及用量、工具结果和终局一致。使用等长夹具路径，归一化临时路径和生成的 ID |

按 JG-0016 的显式分支口径，`drive` 从 34 降到 28，`decide_model_failure` 为 9。
两函数的决策点相加由 33 增到 35。把规则独立出来后，`drive` 多了两处用于
应用三种动作的分派决策，原有规则归属更明确，可以脱离时钟和账本单测。
