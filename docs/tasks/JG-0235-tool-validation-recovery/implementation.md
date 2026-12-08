# JG-0235 生产实现与验收

[任务首页与行为契约](README.md)

## 模块与状态归属

| 模块 | 责任 |
| --- | --- |
| 平台协议层 | 找到完整且可关联的调用，保存供应商原始载荷，按共享工具定义解码。调用级输入错误返回可结算的拒绝；传输、截断和非法调用标识按协议错误处理 |
| 核心工具契约 | 同一批次统一校验已解码的调用，报告字段、原因、合法的下一步。拒绝后不建立待执行意图。方案、工作区前置条件、当前阶段和登记验收继续由对应领域规则判断 |
| 事件账本 | 一次保存模型用量和拒绝，以批次记录投影每个调用的结果，未执行的同批调用标为跳过。既有事件数据继续可读，拒绝和恢复计数可由账本重放 |
| 上下文组装 | 同一协议保留原调用及结果配对。不同协议或无法原生回放时使用便携的拒绝记录。源码只以关联了实际读取回执的证据进入方案诊断和近期目录 |
| 工具执行器 | 继续在执行前核对实际工作区、版本、精确 argv 和权限。仅对能确认尚未写入的冲突开放恢复；不确定状态进入现有对账流程 |

## 迁移顺序

1. 先建立共享拒绝类型、全批拒绝投影和账本重放，接入主循环和最小循环。确保无副作用、模型用量只记一次、主路径与适配器错误能明确分类。
2. 再统一两个真实协议的调用解析错误，复用现有工具 schema 提供字段提示；为解码成功的全部工具启用不依赖工作区授权的通用参数检查，并保留原执行器门禁。
3. 把方案诊断改为结构化回执绑定。用完整行和当前文件 SHA 核实可推荐的历史读取，允许从旧窗口中恢复相关源码与真实执行 ID。
4. 补充连续失败、重启、无法原生重放、权限和版本负例，用旧 Fake 与冻结 C2 的离线回归核对已有行为，最后跑工作区格式、Clippy、Rust 和 Python 工具测试。实际结果回填任务首页。

受理的既有工具调用、原生工具定义、预算上限和人工审批规则是迁移兼容性基线。新事件携带可选字段，旧账本无需重新生成。不调用付费模型。

## Pi 的对应实现

- Pi 在执行前用 pi-schema 校验工具参数，可按 schema 转换可兼容的输入类型。参数错误和执行抛错都成为带原 `toolCallId` 的 `toolResult`，`isError: true`。结果加入消息历史，再交给调度器决定下一次模型请求。Pi 可按调用串行或并行执行，因此同一个批次中的有效调用可以继续。吉光对预执行校验使用整批拒绝，执行期间的错误仍按真实副作用结算。 [Pi 工具执行流程](https://github.com/earendil-works/pi/blob/main/packages/agent/src/agent-loop.ts#L515-L658) · [参数校验和回填](https://github.com/earendil-works/pi/blob/main/packages/agent/src/agent-loop.ts#L734-L777) · [pi-schema 参数校验](https://github.com/earendil-works/pi/blob/main/packages/ai/README.md#validating-tool-arguments)
- Pi 的 `edit` 在落盘前重新读取文件，检查旧文本能否唯一匹配，并检查同一次调用中的替换是否重叠。这足以给普通文件改动提供清楚的前置条件。吉光接受结构化方案后还要根据原读回执验证锚点、SHA 和步骤范围，因此单独投影可提交的版本证据。 [Pi edit 工具](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/core/tools/edit.ts#L147-L212)
- Pi 把原会话保存在按父节点串联的 JSONL 里。压缩追加摘要与 `firstKeptEntryId`，组装模型请求时保留该边界之后的历史。平台故障重试与上下文溢出恢复分别处理。Loop 可通过取消、工具批次终止和 `finishTurn` 扩展决定何时退出。在已核对的通用 loop 中，参数错误按调用反馈，连续同一字段无进展的判定由上层策略决定。 [Pi 会话格式](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/session-format.md) · [Pi 上下文压缩](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/compaction.md) · [Pi 回合控制](https://github.com/earendil-works/pi/blob/main/packages/agent/README.md)

## 离线验收

| 场景 | 实测结果 |
| --- | --- |
| GLM C2 第 25–27 次归档提案 | 在冻结工作区重建真实读取，核对三份原始响应的 SHA。第 27 次失败诊断仍绑定原重放调用，Fake 只改 `solution.evidence[5].read_execution_id`。第 9 轮接受并派发 `S1`，第 10 轮产生首笔有效写入并当轮通过 `compile`，第 11 轮由夹具主动停止 |
| 冻结 C2 完整交付 | 第 4 轮接受并派发，第 5 轮首笔写入和编译，第 9 轮 `Completed`。独立裁判通过构建、格式检查、严格 Clippy、原项目回归及 11/11 项行为检查 |
| 五个 C2 负对照 | 缺反馈、原样重提、跨路径和歧义分别停止于 `ProgressStalled`。版本过期被执行前复核拒绝，夹具停止于 `NeedsInput`。五组均无派发和写入 |
| 工作区测试 | Rust 测试 363 项、Python 离线测试 30 项，格式检查和严格 Clippy 通过。含协议调用 ID、批次不执行、无副作用版本冲突后修复、重启时计数延续、聚焦读回执刷新和原预算门禁 |
| 外部请求 | 0 次 |

[脱敏证据](evidence/offline-acceptance.json) · [回放入口](../../../evals/paired/replay_c2_diagnostic_repair.py) · 核心恢复回归（候选工作区的 `crates/jiguang-core/tests/completion_flow/tool_recovery.rs`）

按 JG-0016 的 AST 口径审查了变更。新增调用受理和拒绝包装为 5 和 2，拒绝投影为 11，原生参数解码为 6，候选源码匹配为 10。参数校验分派为 21，分支分别对应独立工具形状和局部参数约束。主循环从 158 到 166，执行批次从 36 到 39，事件投影入口从 42 到 44。增量来自区分工具拒绝、结算用量以及明确无副作用的版本冲突继续条件。诊断构建、来源绑定和声明式状态判断留在对应模块。
