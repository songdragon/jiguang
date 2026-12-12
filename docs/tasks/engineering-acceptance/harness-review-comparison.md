# 吉光长程编码 Harness 三方独立评审

2026-12-08。评审对象是当时的吉光候选工作区和已整理证据。文档整理已提交至 `222f50d`。同一题面交给 Codex、ZCode 和 Antigravity，Codex 在读取两份桌面回复前完成独立分析。两款桌面应用经文件接收材料和提交评审。

## 证据与归因

| 观察 | 能确认的结论 |
| --- | --- |
| 旧三模型六题对照，两臂各 0/18，34/36 无补丁 | 每臂 26,000 累计 token 和 32,000 字节输入上限造成共同的准入压力。吉光还出现 4 次重复工具停滞。关闭窄预算不能自动解决工具与工程决策问题，同样不能由旧结果判定当前候选。 [旧对照](six-task-paid-results.md) |
| GLM C2 累计第 30 次停止，独立行为 11/11 | 格式与严格 Clippy 仍失败，吉光在预算尚有余量时判定停滞。现行代码已将拒绝按义务分组，并判断模型是否见到诊断、诊断是否减少。仍存在跨义务的总修订限额。需向评测记录展示是哪一项状态、哪个条件触发停止。 [C2 真实续跑](../JG-0235-tool-validation-recovery/glm-c2-continuation.md) · [候选恢复计数](../../../crates/jiguang-core/src/tool_validation.rs#L258) |
| H3 和 H4 的本地回放通过 | 完成门、错误回填、真实工具效果和独立裁判接通。H4 各协议两臂合计 51 次本机请求，编码动作来自夹具。当前候选尚无同条件下的真实模型盲测。 [H3 结构续跑](h3-structure-resume.md) · [H4 审计](h4-turn-audit.md) |
| 模型结算、批次登记和首个工具意图分开 | `ModelFinished` 包含用量、错误、校准样例和拒绝诊断。有效调用到 `ToolBatchAccepted` 才落账。`recover_pending` 先对账已有工具意图，再跳过本批余项。前者是信息落账缺口，后者是现有恢复策略。至今暂无精确断点的中断复现，也无证据将此归为历史 C2 的停机原因。 [模型结算](../../../crates/jiguang-core/src/run.rs#L1372) · [批次登记](../../../crates/jiguang-core/src/run.rs#L1616) · [续跑对账](../../../crates/jiguang-core/src/run.rs#L1809) |

## Codex 的独立方案

**用现有主循环和事件补齐安全边界，再用真实配对决定工程流程如何精简。**

1. **一个数据库事务落两条现有事件。** 校验模型回复后计算预算与调用是否可接受。SQLite 以相同的任务事件版本，原子追加 `ModelFinished` 和 `ToolBatchAccepted`。合法批次携带尝试序号、调用 ID、执行 ID、任务版本、当时有效的授权和模型绑定、工作区指纹，以及已持久化的私有回放引用。播发事件和分派执行放在提交后。预算不足、回复拒绝或可执行条件不足时只记录结算和已有诊断，不产生可恢复批次。SQLite 事务只覆盖数据库事项，外部文件和命令仍由写前意图与对账约束。 [当前 SQLite 追加流程](../../../crates/jiguang-platform/src/storage/sqlite.rs#L81) · [SQLite 原子提交](https://www.sqlite.org/atomiccommit.html) · [外部操作幂等性](https://temporal.io/blog/idempotency-and-durable-execution)
2. **首阶段只接续尚未开始的已落账批次。** 显式续跑的任务版本、工作区、模型协议绑定、有效授权、用户续作指令和预算范围匹配时，保留原调用和执行 ID，并在实际执行前照常校验。已有 `ToolStarted` 的路径沿用当前对账，未知命令结果暂停。部分已执行的旧批次暂沿用现有跳过与回填。旧账本没有足够绑定时走原恢复行为。缺终结用量的计量请求保持预留并按原规则停止，报告未知用量。任务运行所有权、SQLite 版本校验和现有文件前置条件共同防重复执行。 [本地工作区租约](../../../crates/jiguang-platform/src/workspace.rs#L120) · [批次执行入口](../../../crates/jiguang-core/src/run.rs#L2335)
3. **把探索的进展定义为新证据。** 在真实公开红测、当前源码范围与可用修改点齐备时，优先做一个可验收的行为切片。单根因任务对照轻量直接修改。跨文件不变量明显时保留结构化方案。两路的权限、版本前置条件和完成门一致。相关写入后先跑登记的低成本检查，真实诊断与路径、当前源码版本和验收项绑定回填。允许为了补回当前请求中丢失的源码而重读；对同一版本、同一范围且已经呈现的重复读取判为无进展。 [候选进度判定](../../../crates/jiguang-core/src/run/stall.rs#L19) · [Pi 参数校验及 toolCallId 回填](https://github.com/earendil-works/pi/blob/main/packages/agent/src/agent-loop.ts) · [OpenCode v1.18.18 重复工具与中断路径](https://github.com/anomalyco/opencode/blob/v1.18.18/packages/opencode/src/session/processor.ts)
4. **保持模型专用原生请求边界。** 每个兼容窗口稳定排列任务契约、项目指令与工具定义，工作区变化、诊断、动态预算在后部。换窗按合法调用组处理，当前编辑所需的版本化源码、失败回执和待验收项优先于旧探索。切模型仅迁移可移植事实，原生签名和不兼容的回放历史留在原绑定。预算按实际发送的正文估算并在冷缓存下预留，供应商终结回执到齐后再结算。把协议内的前缀字节变化、实报缓存读取、实报总输入、预留误差和输出上限分开记录。 [Codex 工具顺序、前缀与压缩](https://openai.com/index/unrolling-the-codex-agent-loop/#performance-considerations) · [Codex 当前续跑协议](https://learn.chatgpt.com/docs/app-server#resume-a-thread) · [Pi 压缩](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/compaction.md) · [OpenAI](https://developers.openai.com/api/docs/guides/prompt-caching) · [DeepSeek](https://api-docs.deepseek.com/guides/kv_cache/) · [智谱](https://docs.bigmodel.cn/cn/guide/capabilities/cache)

### 首个交付与试验设计

- 用同一普通 CLI 在确定的 SQLite 提交边界注入真实进程中断。覆盖事务前、提交后但首个工具意图前、首个文件写后且回执前。正向断言相同调用 ID、费用单次结算、文件仅写一次、续跑后独立验收。负向覆盖外部改动、授权/任务/模型范围变化、缺用量、过预算、旧账本、重复续跑和不明命令结果。现有三协议回放沿用同一合同。事务前外部模型请求仍可能发生，保留未结算状态。
- 工程效果看三点。首次有实际改动、首次可用公开行为证明的修改、最终独立的功能及工程质量通过。同一评测记录显示在哪个阶段停，避免靠首笔文件落盘提前报成功。利用 H4 的完整配对查流程。后续冻结陌生的一道行为修复和一道跨模块工程题，双方只见同一公开检查。固定同一模型版本、推理档、工具/权限、窗口/输出/累额、运行时限和独立裁判。报告终态、独立结果、误完成、重复观察、缓存及实际用量。若要找出方案门的净效应，再只切换结构化方案要求一项。样本有限时只记录方向和失败归因。 [H4 计量计划](h4-metered-plan.md) · [SWE-bench 独立评分入口](https://www.swebench.com/SWE-bench/reference/cli/#swebench-eval-dataset)

## ZCode 的独立方案

ZCode（GLM-5.4 高）主张把 `append_batch`、安全续执和终审前缀稳定纳入首个交付。它对比了“同事务追加两条既有事件”和“给 `ModelFinished` 增加内嵌批次字段”，首选前者，以保留现有账本格式和审计口径。续执范围还包括已完成批次成员之后尚未开始的余项。它也提出使用内置只读发现工具、在重定向中列已读范围和缺失事实，并对受保护的方案字段返回差异。终局应自动推进已登记的行为、格式、严格 Clippy 和结构检查。实测按首写、缓存、各类验收和误完成分别记录。

**采纳两点。** 一是用原事件原子追加，保留现有分析工具识别的事件顺序。二是使用真实发出的终审请求做字节级对照。H4 归档的终审中，Sol 改了 `tool_choice`，两个 Messages 的 `system` 与 `tools` 都变了，公共输入块计数为零。该现象证明请求结构改变，真实缓存失效幅度还需要供应商回执。 [H4 逐轮审计](h4-turn-audit.md)

**收紧三条。** 原子提交保护提交后的模型决策。若供应商已收到请求而本机事务尚未提交，仍应保留未结算请求的额度，按当前停机规则处理。首阶段只接续尚未开始任一成员的批次，部分完成余项要增加逐成员快照证明后再考虑。把 `verify` 视为运行已登记命令，单独沿用隔离与副作用约束。保持合法工具目录稳定、动态状态后置的原则适用，缓存注解由端点能力决定。DeepSeek 的 Messages 兼容入口明确忽略 `cache_control`，通用适配器也不能假定 GLM 支持同一断点。 [DeepSeek Messages 字段](https://api-docs.deepseek.com/guides/anthropic_api/#message-fields) · [Anthropic Prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)

## Antigravity 的独立方案

Antigravity（Gemini 4 Neon Extra High）倾向减少主循环的强制编排，采用基础读改验、确定性的 `CompletionGate` 和可选结构化方案。它同样首选两事件原子追加，同时要求保留部分落盘的多文件修改事实。它建议在同批纯只读且互不依赖时，让合法调用执行、错误项原位回填。评测用最小循环、轻量完成门和可选结构化方案做增量对照，并将公开工程质量义务纳入任务合同。

**采纳两个经复核的发现。**

- **H4 的运行时合同比独立裁判窄。** 真实和离线两套 H4 入口共用任务准备。任务只登记单包多目标编译与公开命名行为检查，`allowed_commands` 为空。独立裁判另做全仓构建、格式、严格 Clippy、全仓回归和隐藏行为。双方同受此限制，仍可以比较原合同下的完整交付，但很难分清失败来自模型不会修，还是模型在授权范围内拿不到该类诊断。保持冻结 H4 作为历史对照。新建版本时，双方先共享精确登记的公开格式、lint 和合适的回归入口，隐藏行为继续隔离。 [任务合同](../../../evals/paired/replay_holdout_pair.py#L117) · [H4 增加登记行为检查](../../../evals/paired/replay_h4_pair.py#L68) · [真实入口复用](../../../evals/paired/metered_h4.py#L122) · [独立裁判](../../../evals/paired/holdout.py#L126)
- **多文件 `apply_patch` 的正常中途失败漏记已写子集。** 逐文件落盘后，如取消或后一个文件失败，当前路径只在可读文本中写出 `Applied` 路径。当前结构化 `recovered_file_edits` 只允许已对账的错误结果，`confirmed_file_edits()` 对普通失败没有该子集。先制造第一文件已落盘、第二文件失败的反例，确认当前源码版本和已有验收是否正确失效。修复应记录经核实的实际路径及前后 SHA，保留其余文件的原状和未知状态，再沿用现有回执校验与证据投影。 [多文件写入](../../../crates/jiguang-platform/src/tools.rs#L390) · [确认修改的投影](../../../crates/jiguang-core/src/ports.rs#L409) · [回执校验](../../../crates/jiguang-core/src/event/tool_projection.rs#L325)

它还指出部分提示词引用旧自研题夹具。当前源码确有具体文件名与旧任务专用修复分支，优先在陌生仓库上确认误触发，再把证据抽取改成通用输入。跑次中的约 36k 输入和约 78k 代理预留来自 H4 本机模拟，旧 C2 代码中的字节预留公式是另一个证据。校准时按入口和协议分别用真实结算回执验证裕量。 [候选提示词](../../../crates/jiguang-core/src/context.rs#L37) · [C2 预留](../../../evals/paired/metered_c2.py#L86) · [H4 本地审计](h4-turn-audit.md)

## 三方案对比

| 维度 | Codex | ZCode | Antigravity |
| --- | --- | --- | --- |
| 首要交付 | 原子落账，首阶段仅接续整批尚未开始的调用 | 原子落账，有条件继续旧批次余项，首个交付同时加终审前缀断言 | 同时修原子落账、部分落盘事实、恢复、前缀和质量合同 |
| 首笔修改 | 对可定位的单根因作轻量直改对照，复杂跨文件仍可提交方案 | 内置只读工具加缺失证据提示，沿用方案要求并明确字段级修订 | 基础循环默认直改，将强制方案降为可选，纯只读组尝试逐调用处理 |
| 质量和完成 | 有效首写、公开行为绿、完整独立交付分三档 | 写后自动推进已经登记的质量义务，保留原约束的字段诊断 | 调整新版本公开合同，提供独立裁判所需的公开工程反馈 |
| 缓存与换窗 | 兼容范围内稳前缀，换窗与切模型按原生绑定及回执规则 | 重点修复 H4 Messages 终审切换导致前缀重建 | 各协议沿用稳定工具目录，按支持能力约束可调用工具，按完整调用组切窗 |
| 效果测量 | 先复现安全边界，再在陌生冻结题配对，最后单改方案门 | 同预算 H4，分别记录首写、质量、误完成和实报缓存 | 裸循环、带完成门的轻量循环、加入结构化方案逐项对照，保留陌生跨文件题 |

## 建议采纳的顺序

1. **补齐两条可证伪的事实边界。** 先复现结算与批次未原子提交的断点，再核对多文件中途错误丢失精确写入事实的反例。原子追加沿用已有事件，完整批次只在原作用域安全匹配并且无任何已启动成员时允许续跑。普通和最小循环分别锁定各自的产品契约，确保相同的模型结算语义。部分批次续执、任意外部命令重放、未知用量下自动补发都超出第一步。外部请求与数据库事务之间的未知结算保持显式。
2. **单独验证终审前缀。** 吸收 ZCode 的转发正文 diff 及三协议测试。Responses 可验证 `allowed_tools` 或 `none` 与稳定工具目录的配合，Messages 保留同一作用域的工具、系统指令和签名配对。其他端点按文档和实测能力适配。厂商可获得的缓存回执用于衡量实效。切换需要的权限和运行时守卫优先，短请求、换窗和明确的兼容模式切换也各有合理边界。 [OpenAI function calling](https://developers.openai.com/api/docs/guides/function-calling#tool-choice) · [Pi 压缩切点](https://docs.pi.dev/latest/compaction#cut-point-rules)
3. **对齐新盲测的公开反馈和工程质量要求。** 吸收 Antigravity 的三阶梯，先冻结“最小循环与加完成门”两组，工具表、前缀策略和检查入口保持相同。再在带完成门的路径单独切换是否强制提交结构化方案。对首笔修改早到但独立质量未通过的样本，逐项追踪是否已能获得诊断、是否重新编辑及是否在最终版本复验。冻结题面和原有预算保留原口径，另起同题新版本或陌生题版本评估这些变化。在真实结果出来前，继续把方案简化、纯只读批次部分接受与历史 Profile 清理作为待验证假设。 [长程任务的分步交付与验证](https://www.anthropic.com/research/effective-harnesses-for-long-running-agents)

## 交接记录

两份桌面评审都在吉光既有项目的新会话完成。ZCode 仅批准当次指定文件写入。Antigravity 的外部检索长时间停滞后，在原会话基于已核实资料完成文件。Codex 的行业来源在文中附链接。原临时输入和回信按项目文件交接约定清理，下列摘要用于识别本轮记录。

| 文件 | SHA-256 |
| --- | --- |
| 同一评审题面 | `fe0311aa834a3bc226c4b5691ac89d9799095a8812ccb7c845d61326c8ca390b` |
| ZCode 回复 | `28c3a213a4bffd0d4463282c426ae7b7ce0f147b505a28f0322a9aeef70c5123` |
| Antigravity 回复 | `c186d4457197b6b5d54e1ab6197b5e9cf8579cfb502ec97bae2589a39a0539e0` |

本轮交付研究与设计建议。付费编码验收请求为 0。
