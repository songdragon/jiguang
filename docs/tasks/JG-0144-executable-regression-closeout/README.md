# JG-0144 推进真实 CLI 回归与搜索交付

[任务索引](../README.md) · [前序官方续作](../JG-0143-scoped-verification-read/README.md#官方续作) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与原因

Flash 已写出搜索回归候选。测试把 `--fake-script` 传给了 `status`，并只检查返回值为 JSON 对象。独立检查还发现隐藏行为未通过、工具说明未修改。把较长的同仓示例交给模型仍可能丢失命令的参数归属及持久化事件的断言对象。

## 目标与验收

从现有 CLI 入口和已确认的同仓用法中提取紧凑、可核对的调用证据。让定向修复看见启动索引、执行搜索与读取持久事件所需的对应关系。先用冻结失败快照检查编排，再验证真正的搜索行为。

- [x] 本地请求回放确认 `run` 与 `status --events` 的参数归属、Fake 工具调用和持久事件断言均可追溯到工作区证据。
- [x] 用能让断言失败的负例验证生成的搜索回归。覆盖从 CLI 真实调用工具以及检查实际输出的路径。
- [x] 在同一固定独立评分下推进 Flash 搜索补丁，保存结果和实报预算。复验 GPT-6.2 Sol 分页收尾与 GLM-5.4 搜索检查点。

## 实现与回放

从已经观察到的同目录 Rust 集成测试提取短片段。片段覆盖序列化的 `--accept`、Fake 启动与 `verify` 轮次，以及独立的 JSON 状态和 JSONL 事件查询。失败的启动诊断需要时，运行时先读取整个测试设置。提示区分 `run` 的退出码与结构化查询，明确从 `tool_started.intent.execution_id` 关联 `tool_finished.execution_id`，读取 `result.output` 中的行为行。用真实 CLI 和 Fake Provider 核对了两种调用输出、事件配对，以及没有搜索匹配时断言失败。[独立调用探针](evidence/event-fixture.json)

原 `--fake-script` 参数错误的冻结检查点上，第一次缩减请求从 14,361 降至 11,879 字节，仍保留可编辑文件的完整版本。确定同一个目标路径和同一个版本后，运行时把同一轮的多个精确替换合成一次编辑。不同文件与版本的提案仍拒绝，工作区编辑器继续拦截重叠替换。合并后只记录实际执行的调用，原生助手调用 ID 不重放。 [提示词回放](evidence/replay-flag.json) · [编辑回放](evidence/batch.json)

## 三模型续作

首组用同一个构建和已冻结的各模型检查点。独立评分沿用桌面两题标准。本节的结果为续作。原冷启动结果保留在 JG-0132。 [冷启动矩阵](../JG-0132-cross-layer-delivery/README.md#三模型同构建冷启动)

| 模型 | 实报 token | 结果 |
| --- | ---: | --- |
| GPT-6.2 Sol | 3,265 | 只读评审。余 6,735 token，第二次请求估算需 7,265 输入与 1,024 最低输出，未发出。补丁哈希不变，独立评分页题仍为六项全过。 |
| GLM-5.4 | 未知 | 官方 Messages 流未收到 `message_stop`，无最终用量。保守计入 15,000 本地预留，未执行工具。搜索补丁仍缺公开行为和回归证据。 |
| DeepSeek Flash | 4,735 | 模型工具批次触发原来的单次编辑约束，未写入。 |

[GPT 回执与独立评分](evidence/official/openai-events/receipt.json) · [GLM 回执](evidence/official/glm-search/receipt.json) · [Flash 回执](evidence/official/deepseek-search/receipt.json)

Flash 后续一次花费 4,631 token，生成了正确的分离 `run` 与 `status --events` 调用，补丁仍有 `--accept` 参数形状与事件关联错误。再从该写入继续，运行时保留 JSON 验收示例和顶层事件 ID 证据。Flash 花费 4,941 token，确实启动了 Fake 搜索，生成了匹配事件与结果行的断言。该测试仍把 `run` 的 stdout 当 JSON，失败在读取持久事件之前。 [合并后的回执](evidence/official-merge/deepseek-search/receipt.json) · [验收参数回放](evidence/replay-accept.json) · [参数修复回执](evidence/official-accept/deepseek-search/receipt.json)

隔离探针只移除了该测试对启动 stdout 的 JSON 解析和断言，原来生成的事件和结果断言完整保留。使用现在的搜索实现时测试通过；将搜索实现还原到题目起点后，测试在找不到带匹配文本的结果行时失败。探针补丁单独保存，未计入模型成绩。 [诊断差异](evidence/launch-probe.diff) · [正负例证据](evidence/mutation.json)

最后一次实际续作用 4,081 token，把 `run` 返回值改为 `()` 并移除了 JSON 解码。调用方仍索引原来的状态对象，回归编译报 E0608 与 E0277。最终构建补入同批更新调用方的要求。现有 `RegressionBuild` 分支在该编译失败快照上提供了调用和旧状态断言的精确可编辑锚点，下一次可从这份候选直接补齐。实际提交的最终提示和新的首请求均先用本地回放验证。 [最后一次官方回执](evidence/official-stdout/deepseek-search/receipt.json) · [启动输出回放](evidence/replay-stdout.json) · [调用点回放](evidence/caller-replay.json)

Flash 与 GPT 共实报 **21,653 token**。GLM 的 15,000 是无最终用量时的本地预留，单列于构建与预算清单。桌面基准未重跑。 [用量清单](evidence/plan.json)

## 当前判断

先前桌面复盘主张写后先验新增回归，ZCode 也区分了预算与工具约束的失败。本轮写后验证确实逐步暴露了真实 CLI 启动、解析和调用点问题。Flash 的下一项是验证清理旧调用点后由模型产出的回归是否通过正负例，再推进隐藏行为与工具说明。GPT 需要先解决补读后的评审额度，GLM 需要继续区分流完整性与用量回执。 [Antigravity 反馈](../JG-0073-blind-self-development/evidence/desktop-baseline/review-antigravity.txt) · [ZCode 反馈](../JG-0073-blind-self-development/evidence/discussion-zcode.md) · [JG-0145](../JG-0145-review-continuation-budget/README.md)

最终代码通过格式检查、严格 Clippy、239 项工作区测试、20/20 离线用例和 4/4 中断恢复。 [离线结果](evidence/offline.json) · [签名恢复](evidence/recovery.json)

JG-0145 的官方续作修好了调用点。原样复验模型补丁的回归通过，恢复起始搜索实现后，同一回归因未找到匹配行而失败。最新补丁已覆盖原任务三个要求路径并通过六项评分中的五项。UTF-8 隐藏行为仍待修复。 [实际变异结果](../JG-0145-review-continuation-budget/evidence/flash-mutation.json) · [最新独立评分](../JG-0145-review-continuation-budget/evidence/official-boundary-run/deepseek-search/grade.json)
