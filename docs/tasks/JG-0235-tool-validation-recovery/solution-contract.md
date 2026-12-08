# JG-0231 从问题定义到实现方案的自动交接

**第一阶段完成 · 2026-12-06**

[第一阶段实现和验收](solution-implementation.md) · [任务索引](../README.md) · [JG-0229 当前实现](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0229-verifiable-first-change/implementation.md) · [C2 历史结果](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0228-prompt-tool-assembly/results.md)

## 目标与验收

复杂编码任务先形成一份有源码依据、能推导出实现和验证顺序的方案。吉光自行检查方案的执行前提，将当前步骤交给已有的 `plan_change`，完成修改、检查、修复和复验。开发过程中无人工方案审批或逐步确认。用户在交付后 review 代码和验收证据。执行权限仍来自任务和既有授权。

JG-0229 已经能约束一笔修改的范围并安排写后检查。它接收「改哪条行为、在哪接入、用什么检查」。本设计补上这些决定的来源，以及当完整任务有多个行为或发现方案错误时如何继续。C2 两个历史候选到第 23 轮才写，构建和既有回归通过，独立行为仍是 5/11。第一阶段的目标是用确定性的离线用例验证从源码证据到完整交付的路径。

- [x] Fake 能从定点读取、提交方案走到自动生成 `plan_change`。首笔修改接入现有代码，写后自动验证，第二笔能继续执行。
- [x] 工具拒绝过期或伪造的源码引用、未授权的命令、未登记的检查以及不完整的后续步骤，并指出可恢复的缺口。
- [x] 实现错误在同一步修复。方案被证据推翻时，自动修订剩余计划并继续。取消、资源耗尽、写入未对账和权限冲突走已有处理。
- [x] 恢复和上下文压缩后能找回生效方案、当前步骤和失败证据。重放不会重复派发已结算的动作。
- [x] 冻结 C2 用 Fake 续段跑到最终编译、格式、公开测试及独立裁判，并分别记录证据来源。

## 1. 提示词如何引导推导

### 稳定 System Prompt 增量

保留现有专业软件工程师角色和工程原则。在支持本流程的候选 Profile 中加入以下稳定指令。简单修改沿用直接路径。跨入口、模块或持久化合同的任务进入方案阶段。运行时根据明确的任务结构和首轮证据触发，也接受模型主动提交。开局两批探索仍未形成下一步时要求聚焦到一个会改变方案的疑问。这个阈值用于要求模型作出决策，模型请求预算和窗口由现有规则管理。 [现有 System Prompt](../../../crates/jiguang-core/src/context/engineering_prompt.md) · [首笔修改规则](../../../crates/jiguang-core/src/run/change_plan.rs)

> For a nontrivial change, first describe the problem as observable behavior. State what happens now, what must happen after the change, which existing behavior callers rely on, and how you will tell the difference.
>
> Trace the current entry point to the code or data that owns the behavior. Before exploring further, name the specific uncertainty and what finding would change the design or the next edit. Reuse current source receipts and read the smallest useful range. Separate observed facts from assumptions. Use the repository’s existing interfaces, data structures, and verification facilities where they fit.
>
> Explain the proposed algorithm or data flow, its invariants, its handling of missing or invalid state, and the implementation order. Record a tradeoff when a real alternative changes correctness, cost, or scope. Divide the work into connected steps with an expected result and an available check. For bugs, identify the baseline failure when it can be observed. For refactors, identify the behavior that must stay equivalent. Submit the executable proposal and continue when the runtime accepts it.
>
> After a check fails, compare the observed result with the expected result. Repair inside the current step when the design still holds. If evidence contradicts a design decision or the repair requires a different boundary, cite the check or source receipt and revise the remaining solution. Verify on the resulting workspace before reporting completion.

### 每轮实际给模型的内容

| 阶段 | 运行时提供的事实 | 模型接下来要决定什么 |
| --- | --- | --- |
| 定义问题、定点读取 | 用户目标、约束、已有登记检查、已授权命令、已取得的源码证据 | 当前行为和预期行为的差异。哪一个疑问会改变设计，下一次读取如何回答它 |
| 提交方案 | 工具字段、可引用的成功读取回执、允许使用的检查 | 选择实际入口、权威数据、算法或数据流和必要边界。按依赖排序，先写能独立验证的一步 |
| 实施 | 生效方案的 ID 与版本、当前步骤、精确引用、路径和选定检查 | 用当前文件版本完成这一笔修改。发现新的事实时说明它影响哪一个决定 |
| 检查失败 | 检查调用与快照、期望和实测差异、诊断、失败关联的步骤和方案版本 | 先判断是局部实现、设计假设、环境还是证据过期，再选择修复或修订 |

动态状态放在任务投影和工具观察中。候选 Profile 的基础指令和工具定义保持稳定，仍按当前请求实际提供的工具组装提示和检查调用。探索进展按「哪项事实被证实或排除，因而能作出什么决定」判断。运行时可以识别重复回执、过期引用和已知缺口，事实对设计的意义由模型解释并写进方案。修正参数只指出本轮缺失或无效的字段。

## 2. 方案提交工具

建议工具名为 `submit_solution`。这是一个由核心结算的控制调用，投递结构化方案或修订版本。单独提交，成功后由运行时调度下一步。文件编辑、校验命令和任务修订仍用各自的现有入口。

| 字段 | 类型及约束 | 内容 |
| --- | --- | --- |
| `problem` | 必填对象，包含 `current`、`expected`、`constraints` | 当前行为、面向用户或调用方的结果，以及兼容性、数据、权限等边界。`expected` 为带唯一 ID 的可观测结果列表。运行时随接收回执绑定当前任务修订 |
| `evidence` | 必填数组，元素含 `id`、`read_execution_id`、`path`、`sha256`、`symbol`、`finding` | 用已结算且成功的 `read_file` 回执支持结论。`symbol` 是返回行内的字面锚点。运行时取回真实行区间和版本。模型只能描述证据支持什么 |
| `approach` | 必填对象，含 `flow`、`invariants`、`failure_handling`，`tradeoff` 可选 | 入口和数据流或算法、关键不变量、缺失和错误路径。存在有影响的备选时，简述决定和代价。数据量敏感时说明时间、空间复杂度 |
| `steps` | 必填有序数组，元素见下表 | 按依赖先后实现。每个 `problem.expected` ID 至少被一个步骤覆盖。基础步骤可以独立证明领域行为，后续步骤将其接入用户入口 |
| `revision_of` | 首次提交省略。修订时必填对象，含 `solution_id`、`version`、`reason`、`receipt_ids` | 绑定当前生效版本，给出触发修订的已结算源码、失败检查或冲突回执。说明被推翻的决定和剩余步骤如何补救。旧版本留在账本里 |

每个步骤都使用以下字段。

| 字段 | 内容及约束 |
| --- | --- |
| `id` / `covers` / `behavior` | 数组内唯一的步骤 ID、覆盖的结果 ID、一条可验证的行为变化 |
| `entrypoint` / `paths` | 已存在的接线文件，以及本步声明的工作区相对写入路径。含入口、路径唯一，沿用 `plan_change` 的路径规则与上限。创建文件时同组编辑接线文件 |
| `evidence_ids` | 支持该步的 `evidence` ID。必须含接线文件的读取锚点，并能转译为当前 `plan_change` 支持的证据条数。接线文件后续若被前一步修改，激活该步时定点补读当前版本 |
| `criterion_id` | 已登记的写后检查，按 ID 查登记的原 argv。交接时直接作为 `plan_change` 的检查 |
| `behavior_check` | 可选对象，二选一指定已登记的行为检查或已有精确授权的 `argv`，外加 `expected_signal`。包括要实际执行的用例或可观察结果。若主检查已覆盖行为，复用同一回执。行为证据只能由检查产生 |
| `gap` | 可空。若当前证据只缺一项，沿用 `plan_change` 的路径、问题、字面锚点和至多 120 行的范围。缺口只能用于确认当前实现细节，不能代替入口证据或核心方案决定 |

工具接受时核对当前任务修订、必要字段、结果覆盖、真实回执与锚点、源文件版本、工作区路径和检查授权。遇到不匹配返回字段、原因、所需回执或允许范围，模型可在当前修订上重提。接受回执含运行时分配的方案 ID、版本、任务修订、来源快照和首个待执行步骤。`flow`、`finding` 和 `expected_signal` 写明可审阅的工程判断。运行时可以核对引用和执行回执，语义正确性由源码、测试和最终行为共同证明。工具参数不接受「授予权限」「标记通过」或「修改任务目标」的字段。

## 3. Agent loop 自动交接

```mermaid
flowchart TD
    A["定义问题并定点读取"] --> B["提交方案"]
    B --> C{"依据和检查可执行"}
    C -- "缺证据" --> A
    C -- "接受并入账" --> D["把当前步骤交给 plan_change"]
    D --> E["确认落盘并执行写后检查"]
    E -- "局部实现错误" --> F["按诊断修复"]
    F --> E
    E -- "方案假设被推翻" --> G["用失败证据修订方案"]
    G --> B
    E -- "通过，尚有步骤" --> D
    E -- "全部步骤通过" --> H["最终工作区验收"]
    H -- "新回归" --> F
    H -- "方案缺陷" --> G
    H -- "通过" --> I["交付与人工 review"]
```

1. **接收方案。** `submit_solution` 在当前请求的工具表中可用，收到的调用照常结算。通过校验后，以成功的控制工具回执持久化方案。开发流程无需人工接受这份回执。运行时只在当前任务修订内投影最新的成功记录。
2. **派发当前步骤。** 从步骤映射 `behavior → behavior`、`entrypoint → entrypoint`、`paths → paths`、`criterion_id → criterion_id`、`evidence_ids → {path, sha256, symbol}`、`gap → gap`。入口版本变化时先定点刷新，再使用 `plan_change` 的原校验并通过现有本地工具队列落账。批次记录附带任务修订、方案 ID 与版本、步骤 ID。同一步的恢复先找已受理批次及结算记录。模型下一轮直接看到「已选择的修改」，无需重新提交 `plan_change`。
3. **应用改动并检查。** 写入仍走 `apply_patch`、`create_file` 等已有工具和文件版本前置条件。确认副作用批次结算后，沿用 JG-0229 的写后 `verify`，并为该检查保留工具位置。若本步另有 `behavior_check`，主检查通过后优先安排它。已登记项调用 `verify`。精确授权的命令由运行时在本步的 `plan_change` 已结算后排入现有命令执行入口，重新检查原授权并绑定执行前后快照、退出状态和日志。同一步的行为检查未通过时，方案仍停在当前步。已测同一检查和快照则复用回执。
4. **推进或收尾。** 适用检查通过后才推进到下一步。历史步骤回执用于解释进展，交付门槛仍验证最终快照上的全部登记项，以及本方案要求的最终行为检查。后续编辑可能使早先的行为回执失效，最终统一补跑受影响的检查。一个步骤变绿或模型发出完成文本，只能触发完成核对。没有可用的行为命令时，构建回执记为构建证据，外部行为验收继续单独记录。
5. **保持恢复一致。** 启动时先处理已受理批次、未结算写入和冲突，再投影方案状态。接受、派发、写入和检查复用现有 `ToolStarted` / `ToolFinished` 与本地批次事件。内部派发使用现有无供应商调用 ID 的路径，以运行时观察回填模型。控制记录单独持久化，压缩后的工作上下文重建当前方案摘要、切片和失败引用。任务修订使旧方案失效。外部文件变化使受影响的源码引用及检查失效，刷新时使用当前版本并保留用户并发改动。取消、到期和本地工具预算仍优先。

这里有两处明确的现有衔接改动。`plan_change` 当前从最近一次成功计划恢复活动状态，且通常只有当前检查通过后才能接受下一笔。新候选要让方案中持久化的当前步骤决定活动计划。主检查已通过、行为检查仍失败时，沿用本步的写入范围和诊断分支修复。真实修改发生后，重跑主检查，再复验行为。方案被有效修订时，只有旧版在途步骤失效，已经结算的工具及其证据仍可追溯。补充测试命令只有在登记检查结算后由运行时调度，模型自行提交命令仍受现有工具规则约束。 [计划校验](../../../crates/jiguang-core/src/run/change_plan.rs) · [本地工具调度](../../../crates/jiguang-core/src/run.rs#L1883) · [最终完成证据](../../../crates/jiguang-core/src/completion.rs)

## 4. 检查失败后如何回到方案

每次失败回填方案版本、步骤 ID、检查 ID 或精确 argv、验证快照、期望和实测差异、日志或诊断位置及回执 ID。环境异常和普通退出失败分开记录。核心据此控制允许的下一步，模型负责解释失败是否推翻设计。

| 失败原因 | 下一步 | 对方案的影响 |
| --- | --- | --- |
| 编译错误、断言失败，且当前接口、数据流、路径范围和验收仍成立 | 保留当前步骤，按诊断定点补读并修复。产出真实变化后重跑失败检查 | 方案版本不变。行为命令在主检查之后失败时，修复重新挂到同一活动步骤并重跑主检查、失败的行为检查 |
| 源码或实测证明某个设计决定错误，或修复必须跨出当前步骤的边界 | 用同一个 `submit_solution` 提交新版本，引用反证并说明新的边界。已结算编辑作为新的工作区事实，修订里显式列出应补救的前序行为 | 新版被接受时，旧版当前计划退出活动投影。旧失败和检查保留。重新生成第一项尚需实施的 `plan_change`，补跑受影响项。仅需复验的工作直接进入验证队列 |
| 环境、命令权限、超时、缺依赖、零项测试或写入未对账 | 给出具体原因。可恢复的本地错误按现有规则处理。真实权限或环境阻塞进入已有状态 | 保留方案和失败证据。恢复环境或得到授权后重新执行有意义的检查 |
| 同样的失败在同一快照再次出现，或修复后的不同快照仍反复暴露同一原因 | 相同检查与快照复用原失败。两次真实修改后仍出现同一诊断时，要求说明假设、提交定点补证或修订方案。缺新的可执行动作时使用已有无进展状态 | 不同快照上的纯重复修改不得靠重提方案清空停滞记录 |

新方案必须对同一用户目标和现有约束继续负责。结构化修订验证通过后自动恢复。真实授权问题、用户目标冲突和未结算副作用仍按原入口处理。

## 5. 冻结 C2 桌面推演

以下按原题、现有源代码和原授权推演正向交付与两种失败分支。数值、失败分支和回合顺序是设计示例。本次实际历史证据仍是 JG-0228 的两份结果和 JG-0229 的两类脚本续段。 [C2 历史与冻结绑定](evidence/0228-glm-comparison.json) · [现有离线回放](../../../evals/paired/replay_c2_change_plan.py)

### 5.1 定义问题与优先读取

**预期行为。** 增加只读 `jiguang status [TASK_ID] --budget-json`。JSON 顶层恰好是 `task_id`、按 `RunStarted` 顺序的 `runs`、`totals`。每个 Run 显示其真实绑定的模型，Fake 为 `fake`。继续以已有规则选择默认任务，未知任务正常失败。保留普通 `status` 文本、`--json`、`--events` 及其分页行为。`--budget-json` 与另外两个输出开关互斥，无需启动模型。活动任务也能读已持久化账本。

**查询顺序。** 每批先解决一个会改变方案的判断。以下路径均为冻结源代码路径。

| 问题 | 检查的源码入口 | 影响的决定 |
| --- | --- | --- |
| 用量事实在哪，事件如何配对 | `crates/jiguang-core/src/event.rs` 的 `Envelope`、`RunStarted`、`ModelStarted`、`ModelFinished`、`RunSettled`，以及 `model.rs` 的 `Usage`、`CacheUsage`、`TokenReservation` | 用持久化事件作为权威输入，按 Run 单趟处理。回执与缓存、保留量分开计 |
| 用户入口在哪，是否已持有锁 | `crates/jiguang-cli/src/main.rs` 的 `Status` 参数、`commands.rs` 的分派和任务选择、`inspection.rs` 的 `status` | 复用选择规则，新增只读分支在普通 status 的锁和工作区快照之前返回 |
| 更早的公共初始化有没有写入 | `crates/jiguang-platform/src/workspace.rs` 的 `Workspace::discover`、`storage/sqlite.rs` 的 `SqliteStore::open` 与顺序读取 | 冻结实现会创建状态目录、以可写方式打开并执行初始化 SQL。只读分支必须在这些操作之前分派。共用路径解析和查询规则，给预算查询提供已有状态的只读打开方式 |

### 5.2 提交方案并实施两步

**第一步，事件账本投影。** 在 core 中接入纯投影，测试直接给它顺序事件。每遇 `RunStarted`，先将上一个 Run 未匹配的请求记为未知，再开启新 Run，保留该 Run 的 ID 和模型。`ModelStarted` 记录一次尝试及其可选预留。对应的 `ModelFinished` 结算一次。有完整 `Usage` 时加入实报输入、输出和已计量请求数，按字段独立累加回执提供的缓存值。缺用量的已结束请求及仍在途的请求各计一次未知，有预留时把输入估算和输出预留相加，旧事件缺预留算零。按 Run 边界和持久化顺序配对。若对应关系不合法，走现有坏账本错误路径。`RunSettled` 的派生用量不参与再次累加。以各 Run 合成任务总量。扫描 O(事件数)，额外空间 O(Run 数)，包括输出列表和一个在途请求。

- 接入文件选择已读且确认存在的 `crates/jiguang-core/src/event.rs`。声明它与同批新增的投影模块及测试路径。运行时用真实 SHA-256 和 `pub enum Event` 等锚点生成 `plan_change`，主检查选 `compile`。
- 单测覆盖一个完整回执和一个带派生用量的 `RunSettled`、切换模型、缺用量的旧回执、在途预留、两种缓存值独立缺失及空任务。写入后自动执行 `verify("compile")`，再运行原有精确授权的 `cargo test --workspace --locked --offline`，确认新增用例实际执行。编译成功的范围是构建。
- 两个 Run 的例子如下。第一 Run 记录一次输入 7、输出 3 的实报，缓存写为 0，另有一次已结算但无用量、无旧版预留的请求。第二 Run 改用另一个模型，记录一次输入 11、输出 2、缓存读 6 的实报，另有一次在途请求，预留 19 + 5。每个实报回执未提及的缓存字段是未知。旧 Run 的派生汇总即使带有 7 / 3，也不改变结果。

| 范围 | 尝试 / 已结算 / 实报 / 未知 | 实报输入 / 输出 | 未知请求的预留 | 缓存读 / 写 |
| --- | --- | --- | ---: | --- |
| Run A，Fake | 2 / 2 / 1 / 1 | 7 / 3 | 0 | `null` / `0` |
| Run B，另一模型 | 2 / 1 / 1 / 1 | 11 / 2 | 24 | `6` / `null` |
| 合计 | 4 / 3 / 2 / 2 | 18 / 5 | 24 | `6` / `0` |
| 无 Run 的已有任务 | 0 / 0 / 0 / 0 | 0 / 0 | 0 | `null` / `null` |

**第二步，只读 CLI。** 自动交接下一个 `plan_change`，绑定已确认的 CLI 分派入口及 core 投影连接。如需要跨 CLI、平台存储和测试文件，在同一步声明相应已有路径。识别输出开关和冲突后，先走预算查询。复用现有数据目录的解析规则以及「显式 ID 优先，否则最新任务」的选择规则。在 SQLite 的一致读取边界内解析目标并按 `seq` 读取现有日志，然后调用 core 投影并序列化。只读打开不执行建表或迁移，无状态的工作区直接报告无任务。保持正常 SQLite 读取语义，活动写入时读取已提交数据。旧 `status` 的初始化、锁探测和输出路径仍由原分支处理。

- 原有 `compile` 仍是主检查。公开 CLI 测试验证显式 ID 和默认选择、两个互斥开关、未知 ID、已有空任务、活动任务持锁读取、无模型提供方交互、无目录初始化、无账本写入以及旧输出兼容。使用原精确授权的 workspace 测试命令执行。锁文件、状态目录和数据库状态应在用例里直接观察。
- 冻结题只登记 `compile` 和 `format`。完整用例由原授权的测试命令运行，测试通过记相应的公开行为证据。公开测试和隐藏裁判各用独立的测试材料，裁判继续在隔离工作区读取候选补丁。

一次顺利的交接可以在账本中核对以下顺序。模型提交的 `steps` 依次为 `projection` 和 `cli`。前者引用 `Event` 和用量类型，后者引用分派、工作区发现和存储入口。`submit_solution` 成功后，运行时先排入 `projection` 的本地 `plan_change`。模型接到 `event.rs` 与投影模块的写入范围，落盘后依次收到 `compile` 和公开测试回执。两者通过，运行时再排入 `cli` 的 `plan_change`。它使用当时的接线文件版本。C2 最终核对原始登记项，两个步骤各自通过的理由可按回执追溯。

### 5.3 两种失败如何继续

| 推演中的失败 | 回填和判断 | 自动继续 |
| --- | --- | --- |
| 第一笔写后 `compile` 报错。实现把 `TokenReservation` 的 `input` 当成整数，而源码类型是带 `tokens` 的 `InputTokenEstimate` | 检查回执带当前快照、错误位置和字段类型。一遍扫描与每次未知保留量只计一次的方案仍成立 | 在核心投影内修复字段访问。确认落盘后复跑 `compile` 及公开测试，方案版本不变，检查通过后进入 CLI |
| CLI 正向测试以外的负例让候选把预算分支接在普通工作区初始化之后。持锁任务可以读，但「无状态工作区不应创建状态目录」测试失败 | 公开测试回执给出失败前后目录的差异。定点源码表明共用的 `Workspace::discover` 有创建行为，且存储打开会执行初始化。若初版方案采用这种接线，复用已有初始化就是被推翻的设计决定 | 提交方案修订，引用失败回执与源码，重新选择在初始化之前分派、复用纯路径解析、只读打开。用新步骤声明实际需要的 CLI 和平台路径，现有代码与失败用例保留供修复。运行时自动接受、重新派发，重复 `compile` 和原 workspace 测试 |

### 5.4 最终交付

在最终快照验证 `compile`、`format`，并取得当前快照上的公开行为或既有回归回执。独立裁判在原冻结源码的干净工作区应用补丁，另外检查构建、格式、严格 Clippy、原 workspace 回归和既定 C2 行为项。吉光的 `Completed` 与独立评分分别记录。完整离线交付的验收是运行内通过且独立行为 11/11。记录首笔有接入点的写入位置、检查顺序、修订原因、最终快照和实际回执。 [独立评分入口](../../../evals/paired/phase_c_judge.py) · [C2 原定权限与停止条件](solution-implementation.md#c2-评测方法)

## 6. 第一阶段开发顺序与离线验收

| 顺序 | 落地范围 | 验证 |
| --- | --- | --- |
| 1 | 独立候选 Profile、稳定提示词、`submit_solution` 及从成功回执投影的方案 | Fake 正向提交、缺字段、伪造锚点、旧修订、撤销的命令与过期源码拒绝。确认旧 Profile 请求和账本行为 |
| 2 | 接入现有 `plan_change`、主检查与可选行为检查的调度，一次仅一个活动步骤 | 验证模型仅提交一次方案，步骤由运行时逐个派发。覆盖写后验证、最后一次模型请求耗尽后仍可做的本地动作、同快照复用和恢复去重 |
| 3 | 检查失败投影、同一步修复、带反证的方案修订，以及最终快照完成核对 | Fake 驱动局部编译修复、结构性失败导致修订、修订越权拒绝、任务修订变化、压缩恢复和工具预算耗尽 |
| 4 | 原冻结 C2 完整续段及独立评分 | 采用已有 V1/V2 账本作历史对照，在未修改的冻结工作区用 Fake 生成可审计续段。检查原题、源归档、sandbox、授权和裁判摘要，记录原始结果与模拟路径来源，以及最终结果 |

首阶段只做单个候选 Profile、单个活动步骤和顺序交付，复用旧账本的批次与工具事件。带新控制调用的历史由支持该调用的新版读取。保持现有模型绑定、窗口准入、缓存策略和写入权限。复杂任务的自动分派、修订与通过条件均由吉光负责。并行计划、外部规划代理和默认启用分别留待后续决策。

## 本次验证记录

已静态核对当前提示词、`plan_change` 字段和执行逻辑、最终完成判定，以及冻结 C2 的原题、原授权、Git 基线中的只读入口和历史结果。上文 C2 全流程为设计推演。第一阶段实际运行与证据见[实施记录](solution-implementation.md)。
