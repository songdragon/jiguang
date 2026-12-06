# 吉光开发任务

本轮按 [生产级 Agent Loop 设计](../production-agent-loop.md) 与 [可行性评估](../agent-loop-feasibility.md) 重新编号。旧编号对应的研究、回归和 review 记录可通过 Git 历史查阅。

## 任务索引

| ID | 任务 | 优先级 | 状态 | 依赖 |
| --- | --- | --- | --- | --- |
| [JG-0001](JG-0001-real-loop-baseline/README.md) | 真实模型 Agent Loop 基线 | 最高 | 已完成 | — |
| [JG-0002](JG-0002-model-turn-contract/README.md) | 有序 Prompt 与模型协议契约 | P0 | 已完成 | JG-0001 |
| [JG-0003](JG-0003-tool-batch-runtime/README.md) | 成组工具调用与运行预算 | P0 | 已完成 | JG-0002 |
| [JG-0004](JG-0004-model-profiles/README.md) | 按模型配置 Prompt 与工具呈现 | P0 | 已完成 | JG-0002 |
| [JG-0005](JG-0005-completion-evidence/README.md) | 任务版本与行为验收证据 | P0 | 已完成 | JG-0002 |
| [JG-0006](JG-0006-durable-resume/README.md) | 写入中断与跨模型恢复 | P0 | 已完成 | JG-0003、JG-0005 |
| [JG-0007](JG-0007-workspace-integrity/README.md) | 保留用户并发编辑 | P0 | 已完成 | — |
| [JG-0008](JG-0008-git-tool-boundary/README.md) | 内部 Git 与命令授权边界 | P0 | 已完成 | — |
| [JG-0009](JG-0009-cancellation/README.md) | 扫描、进程与取消边界 | P0 | 已完成 | — |
| [JG-0010](JG-0010-messages-adapter/README.md) | 接入独立的 Anthropic Messages 协议 | P0 | 暂缓 | JG-0003、JG-0004 |
| [JG-0011](JG-0011-production-evaluation/README.md) | 生产候选评估与可复现交付 | P0 | 暂缓 | JG-0004、JG-0006、JG-0007、JG-0008、JG-0009、JG-0010、JG-0012、JG-0013、JG-0014 |
| [JG-0012](JG-0012-live-loop-acceptance/README.md) | P0-1 真实 Agent Loop 端到端验收 | 最高 | 已完成 | JG-0003、JG-0005、JG-0006 |
| [JG-0013](JG-0013-context-token-budget/README.md) | 真实任务的上下文回放与 token 预算 | P0 | 已完成 | JG-0003、JG-0004 |
| [JG-0014](JG-0014-cross-project-live-evaluation/README.md) | 第二个公开 Rust 项目的真实循环验收 | P0 | 已完成 | JG-0012、JG-0013 |
| [JG-0015](JG-0015-anthropic-prefix-replay/README.md) | Claude 请求前缀兼容 | P1 | 暂缓 | JG-0010、JG-0013 |
| [JG-0016](JG-0016-runtime-complexity/README.md) | 收敛运行循环与事件投影的复杂度 | P0 | 已完成 | JG-0012 |
| [JG-0017](JG-0017-model-failure-policy/README.md) | 收敛模型调用失败决策 | P0 | 已完成 | JG-0016 |
| [JG-0018](JG-0018-openai-source-context/README.md) | 在实际编码任务中保留 OpenAI 的有效源码上下文 | P0 | 已完成 | JG-0012、JG-0013 |
| [JG-0019](JG-0019-focused-source-budget/README.md) | 复验 DeepSeek 实际任务与 Flash 思考恢复 | P0 | 已完成 | JG-0013、JG-0018 |
| [JG-0020](JG-0020-http-retry-after/README.md) | 在模型服务限流窗口之后继续运行 | P0 | 已完成 | JG-0017、JG-0019 |
| [JG-0021](JG-0021-cross-provider-write-recovery/README.md) | 双向跨模型服务商的写后中断恢复 | P0 | 已完成 | JG-0006、JG-0018、JG-0019、JG-0020 |
| [JG-0022](JG-0022-resume-before-first-run/README.md) | 首次运行启动失败后的任务恢复 | P0 | 已完成 | JG-0006、JG-0021 |
| [JG-0023](JG-0023-self-development/README.md) | 用吉光开发吉光并续跑验收 | P0 | 已完成 | JG-0022、JG-0024 |
| [JG-0024](JG-0024-task-list/README.md) | 在 CLI 找回当前工作区的历史任务 | P0 | 已完成 | JG-0022 |
| [JG-0025](JG-0025-loopback-model-proxy/README.md) | 直连本机模型端点 | P0 | 已完成 | — |
| [JG-0026](JG-0026-bounded-continuation/README.md) | 在同一调用内续跑已结算的长任务 | P0 | 已完成 | JG-0022 |
| [JG-0027](JG-0027-resume-steering/README.md) | 在 Responses 续跑中突出当前用户提示 | P0 | 进行中 | JG-0018、JG-0023 |
| [JG-0028](JG-0028-search-task-goals/README.md) | 自开发功能：按当前目标查找历史任务 | P0 | 已完成 | JG-0024 |
| [JG-0029](JG-0029-task-inspection-refactor/README.md) | 自开发重构：收敛只读任务查询 | P0 | 已完成 | JG-0024 |
| [JG-0030](JG-0030-self-development-interruption/README.md) | 自开发验收：写后跨进程续跑与证据追溯 | P0 | 已完成 | JG-0023、JG-0028、JG-0029 |
| [JG-0031](JG-0031-self-development-integration/README.md) | 自开发候选补丁合入预检 | P0 | 已完成 | JG-0028、JG-0029 |
| [JG-0032](JG-0032-refactor-feedback/README.md) | 观察吉光重构并改进执行引导 | P0 | 已完成 | JG-0031 |
| [JG-0033](JG-0033-continuation-progress/README.md) | 自动续跑识别重复观察 | P0 | 已完成 | JG-0026、JG-0032 |
| [JG-0034](JG-0034-cross-agent-performance/README.md) | 联合评审与真实双模型优化对照 | P0 | 已完成 | JG-0032、JG-0033 |
| [JG-0035](JG-0035-no-op-write-progress/README.md) | 自动续跑按实际文件变化判断写入 | P0 | 已完成 | JG-0033、JG-0034 |
| [JG-0036](JG-0036-closing-budget/README.md) | 验收齐备时优先保留收尾预算 | P0 | 已完成 | JG-0013、JG-0034 |
| [JG-0037](JG-0037-source-retention/README.md) | 核对首写前源码保留 | P0 | 已完成 | JG-0018、JG-0034、JG-0036 |
| [JG-0038](JG-0038-verification-batching/README.md) | 验收批次提示对照 | P0 | 已完成 | JG-0034、JG-0037 |
| [JG-0039](JG-0039-confirmed-edit-source/README.md) | 已确认写入的新版源码回执对照 | P0 | 已完成 | JG-0034、JG-0037 |
| [JG-0040](JG-0040-long-self-development-evaluation/README.md) | 长程自开发独立验收 | P0 | 进行中 | JG-0034、JG-0039 |
| [JG-0041](JG-0041-verifier-context/README.md) | 面向模型的验收诊断 | P0 | 进行中 | JG-0040 |
| [JG-0042](JG-0042-long-task-source-retention/README.md) | 长任务首写前的源码可见性 | P0 | 进行中 | JG-0037、JG-0040 |
| [JG-0043](JG-0043-pending-check-focus/README.md) | 只差一项验收时的修复与收尾 | P0 | 暂缓 | JG-0036、JG-0040 |
| [JG-0044](JG-0044-pre-edit-proof/README.md) | 跨 Run 保留编辑前的验证失败 | P0 | 已完成 | JG-0036、JG-0040、JG-0041 |
| [JG-0045](JG-0045-argument-diagnostics/README.md) | 验收失败诊断对照 | P0 | 已完成 | JG-0040、JG-0043、JG-0044 |
| [JG-0046](JG-0046-token-reservation-calibration/README.md) | 官方模型输入预留校准 | P0 | 暂缓 | JG-0013、JG-0042、JG-0045 |
| [JG-0047](JG-0047-focused-source-reads/README.md) | 宽范围源码读取分页 | P0 | 暂缓 | JG-0040、JG-0042、JG-0046 |
| [JG-0048](JG-0048-verifier-log-tails/README.md) | 验收失败的日志尾部 | P0 | 暂缓 | JG-0045、JG-0047 |
| [JG-0049](JG-0049-grouped-versioned-edits/README.md) | 多文件版本化编辑 | P0 | 暂缓 | JG-0040、JG-0048 |
| [JG-0050](JG-0050-terminal-token-estimate/README.md) | 预算不足时的短请求预留回退 | P0 | 暂缓 | JG-0046、JG-0049 |
| [JG-0051](JG-0051-repeated-verifier-failure/README.md) | 提示同一工作区的重复验收失败 | P0 | 进行中 | JG-0048、JG-0050 |
| [JG-0052](JG-0052-flash-source-view-allocation/README.md) | Flash 源码视图的按需保留 | P0 | 暂缓 | JG-0040、JG-0042、JG-0048 |
| [JG-0053](JG-0053-peer-regression-review/README.md) | 四方公开题复验与长任务优化复盘 | P0 | 已完成 | JG-0034、JG-0040、JG-0051、JG-0052 |
| [JG-0054](JG-0054-standalone-verifier-feedback/README.md) | 独立验证重复验收反馈 | P0 | 已完成 | JG-0040、JG-0051、JG-0053 |
| [JG-0055](JG-0055-versioned-edit-checkpoint/README.md) | Flash 的版本化编辑提示 | P0 | 暂缓 | JG-0040、JG-0052、JG-0053 |
| [JG-0056](JG-0056-verified-delivery-phases/README.md) | 分阶段交付的真实对照 | P0 | 已完成 | JG-0040、JG-0054、JG-0055 |
| [JG-0057](JG-0057-diagnostic-source-retention/README.md) | 诊断源码保留与验收续跑 | P0 | 已完成 | JG-0040、JG-0054、JG-0056 |
| [JG-0058](JG-0058-verified-closeout-reserve/README.md) | 在总预算内预留长任务验收 | P0 | 已完成 | JG-0040、JG-0056、JG-0057 |
| [JG-0059](JG-0059-write-version-receipts/README.md) | 文件版本拒绝与写入回执保留 | P0 | 已完成 | JG-0056、JG-0057、JG-0058 |
| [JG-0060](JG-0060-final-quality-recovery/README.md) | 长任务的工程验收恢复 | P0 | 已完成 | JG-0040、JG-0057、JG-0058、JG-0059 |
| [JG-0061](JG-0061-diagnostic-source-selection/README.md) | 按失败诊断选择当前源码 | P0 | 进行中 | JG-0053、JG-0060 |
| [JG-0062](JG-0062-regression-acceptance/README.md) | 让新增回归覆盖进入登记验收 | P0 | 已完成 | JG-0061 |
| [JG-0063](JG-0063-resume-verification-evidence/README.md) | 在续跑中保留历史验收证据 | P0 | 进行中 | JG-0062 |
| [JG-0064](JG-0064-budgeted-final-delivery/README.md) | 在剩余预算内修复并提交验收证据 | P0 | 已完成 | JG-0058、JG-0063 |
| [JG-0065](JG-0065-post-edit-compiler-recovery/README.md) | 用当前编译诊断修复已写入的补丁 | P0 | 已完成 | JG-0061、JG-0064 |
| [JG-0066](JG-0066-context-budget-and-discovery/README.md) | 对照单请求上限并修复根目录发现 | P0 | 已完成 | JG-0037、JG-0065 |
| [JG-0067](JG-0067-prewrite-context-replay/README.md) | 验证首写前保留精确源码与重复失败回执 | P0 | 已完成 | JG-0037、JG-0066 |
| [JG-0068](JG-0068-budgeted-assertion-recovery/README.md) | 在剩余预算内恢复单一回归断言失败 | P0 | 已完成 | JG-0065、JG-0066、JG-0067 |
| [JG-0069](JG-0069-in-run-diagnostic-recovery/README.md) | 在同一 Run 内进入有证据的恢复 | P0 | 已完成 | JG-0068、JG-0061 |
| [JG-0070](JG-0070-cross-crate-early-build/README.md) | 提前验证跨 crate 全目标构建 | P0 | 已完成 | JG-0069、JG-0061 |
| [JG-0071](JG-0071-remaining-budget-quality-recovery/README.md) | 验证预算紧张时的定向质量修复 | P0 | 进行中 | JG-0069、JG-0070 |
| [JG-0072](JG-0072-final-verification/README.md) | 在原 Run 补齐最后一项验收 | P0 | 进行中 | JG-0071 |
| [JG-0073](JG-0073-blind-self-development/README.md) | 两道自开发同题的独立验收 | P0 | 进行中 | JG-0071、JG-0072 |
| [JG-0074](JG-0074-source-before-history-trim/README.md) | 预算收紧时先压缩探索消息 | P0 | 进行中 | JG-0073 |
| [JG-0075](JG-0075-early-registered-regression/README.md) | 提早执行新增的登记回归 | P0 | 进行中 | JG-0073 |
| [JG-0076](JG-0076-verification-log-tail/README.md) | 优先展示失败检查的末尾诊断 | P0 | 进行中 | JG-0075 |
| [JG-0077](JG-0077-delivery-tool-budget/README.md) | 为验收和必需写入留出工具额度 | P0 | 进行中 | JG-0075、JG-0076 |
| [JG-0078](JG-0078-write-file-creation-diagnostic/README.md) | 明确新建文件的 JSON null 参数 | P0 | 已完成 | JG-0077 |
| [JG-0079](JG-0079-regression-closeout/README.md) | 在剩余额度内补齐回归与验收 | P0 | 进行中 | JG-0077、JG-0078 |
| [JG-0080](JG-0080-focused-closeout-tools/README.md) | 将收尾请求限定到登记回归 | P0 | 进行中 | JG-0079 |
| [JG-0081](JG-0081-creation-tool-and-retest/README.md) | 复测定向收尾并简化新建文件调用 | P0 | 进行中 | JG-0080 |
| [JG-0082](JG-0082-fixture-contract-projection/README.md) | 核对夹具契约投影与写后第二轮修复 | P0 | 进行中 | JG-0081 |
| [JG-0083](JG-0083-backtrace-call-sites/README.md) | 在定向修复中保留失败调用点 | P0 | 进行中 | JG-0082 |
| [JG-0084](JG-0084-failed-command-evidence/README.md) | 保留回归里实际失败的子进程诊断 | P0 | 进行中 | JG-0083 |
| [JG-0085](JG-0085-followup-repair-budget/README.md) | 在剩余预算内修复 Fake 脚本夹具 | P0 | 进行中 | JG-0084 |
| [JG-0086](JG-0086-format-in-run/README.md) | 在同一 Run 完成已授权的单文件格式收尾 | P0 | 进行中 | JG-0085 |
| [JG-0087](JG-0087-unchanged-edits/README.md) | 拒绝无变化编辑并保留定向修复证据 | P0 | 进行中 | JG-0086 |
| [JG-0088](JG-0088-flash-compact-reservation/README.md) | 减少 Flash 定向修复请求并校准预算预留 | P0 | 已完成 | JG-0087 |
| [JG-0089](JG-0089-stable-regression-repair/README.md) | 用顺序失败的实际证据修复不稳定回归 | P0 | 已完成 | JG-0088 |
| [JG-0090](JG-0090-focused-line-edits/README.md) | 用已读行号执行版本绑定的定向编辑 | P0 | 已完成 | JG-0089 |
| [JG-0091](JG-0091-clean-tree-matrix/README.md) | 同一候选从干净树复测两道原题 | P0 | 已完成 | JG-0090、JG-0073 |
| [JG-0092](JG-0092-receipt-calibration/README.md) | 用同一 Run 的实际回执校准输入预留 | P0 | 已完成 | JG-0091 |
| [JG-0093](JG-0093-flash-prompt-projection/README.md) | 缩减 Flash 普通请求的重复信息并复验原题 | P0 | 已完成 | JG-0092 |
| [JG-0094](JG-0094-first-edit-budget/README.md) | 让 Flash 首次编辑在工具消息裁剪后仍有源码和输出额度 | P0 | 已完成 | JG-0093 |
| [JG-0095](JG-0095-regression-recheck-and-source/README.md) | 保住 Flash 可编辑源码并在 GPT 回归收尾前自动复检 | P0 | 已完成 | JG-0094、JG-0092 |
| [JG-0096](JG-0096-formatter-scope-and-compiler-repair/README.md) | 限制 Flash 的收尾命令入口并定向续作缺失函数 | P0 | 已完成 | JG-0095 |
| [JG-0097](JG-0097-bounded-first-action-and-resume/README.md) | 约束 Flash 首写动作并从已核实的 GPT 编译诊断续作 | P0 | 已完成 | JG-0096 |
| [JG-0098](JG-0098-checkpoint-context/README.md) | 从原账本续跑并校准 Flash 首写额度 | P0 | 进行中 | JG-0097、JG-0092 |
| [JG-0099](JG-0099-bounded-inspection/README.md) | 首写前有限补读与回归优先复验 | P0 | 进行中 | JG-0098 |
| [JG-0100](JG-0100-retained-source/README.md) | 保留编辑所需源码并校准未完成响应的输入回执 | P0 | 进行中 | JG-0099 |
| [JG-0101](JG-0101-visible-source/README.md) | 恢复当前请求裁掉的源码并复核首写 | P0 | 进行中 | JG-0100 |
| [JG-0102](JG-0102-scoped-diagnostic/README.md) | 定向消化跨文件编译错误与回归 panic | P0 | 进行中 | JG-0101 |
| [JG-0103](JG-0103-contract-review/README.md) | 按原始契约复核交付 | P0 | 进行中 | JG-0102 |
| [JG-0104](JG-0104-pinned-edit/README.md) | 将已读证据转成定向编辑 | P0 | 进行中 | JG-0103 |
| [JG-0105](JG-0105-reviewed-closeout/README.md) | 行为失败修复与预算内复核结案 | P0 | 进行中 | JG-0104 |
| [JG-0106](JG-0106-regression-build/README.md) | 修复注册回归的编译失败与严格质量 | P0 | 进行中 | JG-0105 |
| [JG-0107](JG-0107-resumed-input-budget/README.md) | 续作的输入预留与集成测试夹具 | P0 | 进行中 | JG-0106 |
| [JG-0108](JG-0108-cli-invocation-repair/README.md) | 从真实 CLI 诊断修复测试初始化 | P0 | 进行中 | JG-0107 |
| [JG-0109](JG-0109-reasoned-fixture-repair/README.md) | 让 Flash 完成夹具的执行修复 | P0 | 进行中 | JG-0108 |
| [JG-0110](JG-0110-bounded-fixture-edit/README.md) | 消除夹具修复的输出瓶颈 | P0 | 已完成 | JG-0109 |
| [JG-0111](JG-0111-format-contract-review/README.md) | 事件分页的格式收尾与合同复核 | P0 | 进行中 | JG-0110 |
| [JG-0112](JG-0112-regression-review-action/README.md) | 将可定位的回归薄弱点转为复核编辑 | P0 | 进行中 | JG-0111 |
| [JG-0113](JG-0113-clean-matrix/README.md) | 在同一构建上重测冻结的两道题 | P0 | 已完成 | JG-0112 |
| [JG-0114](JG-0114-first-write-budget/README.md) | 校准普通请求预留并提前收敛首写上下文 | P0 | 已完成 | JG-0113 |
| [JG-0115](JG-0115-baseline-discovery/README.md) | 复现基线失败后保留批内只读发现 | P0 | 已完成 | JG-0114 |
| [JG-0116](JG-0116-prewrite-context-budget/README.md) | 保留首写前发现证据与编辑输出额度 | P0 | 已完成 | JG-0115 |
| [JG-0117](JG-0117-flash-first-edit-source-budget/README.md) | 按可用输出额度扩展 Flash 首写源码视图 | P0 | 已完成 | JG-0116 |
| [JG-0118](JG-0118-search-anchored-first-edit/README.md) | 从精确搜索命中准备首写源码 | P0 | 已完成 | JG-0117 |
| [JG-0119](JG-0119-implementation-search-focus/README.md) | 从混合搜索结果定位实现源码 | P0 | 已完成 | JG-0118 |
| [JG-0120](JG-0120-gpt-quality-preflight/README.md) | 在生成回归前修复已通过行为的实现质量 | P0 | 已完成 | JG-0119 |
| [JG-0121](JG-0121-flash-prepared-source-retention/README.md) | 保留 Flash 首写锚点并限制补读 | P0 | 已完成 | JG-0119 |
| [JG-0122](JG-0122-flash-unresolved-names/README.md) | 聚合同一文件的未解析名称错误并局部修复 | P0 | 已完成 | JG-0121 |
| [JG-0123](JG-0123-regression-fixture-evidence/README.md) | 创建回归前提供仓库现有测试惯例 | P0 | 已完成 | JG-0120、JG-0122 |
| [JG-0124](JG-0124-regression-execution-proof/README.md) | 验证回归用例确实执行并聚焦 CLI 参数修复 | P0 | 已完成 | JG-0123 |
| [JG-0125](JG-0125-contract-review-budget/README.md) | 聚焦未交付要求并回放复核预算 | P0 | 进行中 | JG-0124 |
| [JG-0126](JG-0126-scoped-closeout-repairs/README.md) | 限定复核工具并修复 Flash 注册验收参数 | P0 | 进行中 | JG-0125 |
| [JG-0127](JG-0127-regression-fixture-dependencies/README.md) | 在回归修复时消除跨测试文件的未定义依赖 | P0 | 进行中 | JG-0126 |
| [JG-0128](JG-0128-fake-regression-contract/README.md) | 用仓库的真实工具定义修复 Fake 回归 | P0 | 进行中 | JG-0127 |
| [JG-0129](JG-0129-repeated-fixture-action-anchors/README.md) | 为重复的回归动作提供唯一源码锚点 | P0 | 进行中 | JG-0128 |
| [JG-0130](JG-0130-versioned-multi-range-repair/README.md) | 按版本编辑同一文件的多个源码范围 | P0 | 进行中 | JG-0129 |
| [JG-0131](JG-0131-fake-fixture-verification/README.md) | 修复 Fake 回归中失败的内层验收与结果读取 | P0 | 进行中 | JG-0130 |
| [JG-0132](JG-0132-cross-layer-delivery/README.md) | 在跨层冷启动任务中及早覆盖剩余交付项 | P0 | 进行中 | JG-0130 |
| [JG-0133](JG-0133-focused-write-retries/README.md) | 保留跨层 CLI 与编译修复的写入阶段 | P0 | 进行中 | JG-0132 |
| [JG-0134](JG-0134-compiler-contract-continuation/README.md) | 从编译诊断继续 CLI 接线与缺失定义修复 | P0 | 进行中 | JG-0133 |
| [JG-0135](JG-0135-scoped-paths-and-bindings/README.md) | 保留修复证据并校准局部编辑预算 | P0 | 进行中 | JG-0134 |
| [JG-0136](JG-0136-output-limit-retry/README.md) | 修复输出截断重试与可见源码重复读取 | P0 | 进行中 | JG-0135 |
| [JG-0137](JG-0137-current-edit-anchors/README.md) | 识别待创建回归文件并补全编译修复锚点 | P0 | 进行中 | JG-0136 |
| [JG-0138](JG-0138-retained-delivery-evidence/README.md) | 保留接线补读与低预算回归交付证据 | P0 | 进行中 | JG-0137 |
| [JG-0139](JG-0139-executable-regression-and-cli-repair/README.md) | 保留可执行回归契约并推进 CLI 接线写入 | P0 | 已完成 | JG-0138 |
| [JG-0140](JG-0140-verification-context/README.md) | 按当前验收证据组装续作并收尾格式检查 | P0 | 已完成 | JG-0139 |
| [JG-0141](JG-0141-preflight-edit-evidence/README.md) | 在调用模型前准备可编辑的验收证据 | P0 | 已完成 | JG-0140 |
| [JG-0142](JG-0142-verify-visible-edits/README.md) | 约束定向编辑范围并验证搜索补丁交付 | P0 | 已完成 | JG-0141 |
| [JG-0143](JG-0143-scoped-verification-read/README.md) | 恢复定向验证中的限域读取并给输出留预算 | P0 | 已完成 | JG-0142 |
| [JG-0144](JG-0144-executable-regression-closeout/README.md) | 推进真实 CLI 回归与搜索交付 | P0 | 已完成 | JG-0143 |
| [JG-0145](JG-0145-review-continuation-budget/README.md) | 保留合同评审补读后的判断额度 | P0 | 已完成 | JG-0144 |
| [JG-0146](JG-0146-search-preview-boundary/README.md) | 验收长行搜索的 UTF-8 预览上限 | P0 | 已完成 | JG-0145 |
| [JG-0147](JG-0147-review-evidence-selection/README.md) | 保留合同评审所需的实现证据 | P0 | 进行中 | JG-0145 |
| [JG-0148](JG-0148-repair-progress-budget/README.md) | 为同一行为失败保留诊断和复验机会 | P0 | 进行中 | JG-0145 |
| [JG-0149](JG-0149-cold-matrix-context-retry/README.md) | 核对供应商上下文重试与三模型冷启动结果 | P0 | 已完成 | JG-0148 |
| [JG-0150](JG-0150-cold-first-edit-evidence/README.md) | 为冷启动首写保留可执行的源码范围 | P0 | 进行中 | JG-0149 |
| [JG-0151](JG-0151-declaration-and-regression/README.md) | 补齐存储声明、回归启动与定向读取计量 | P0 | 已完成 | JG-0150 |
| [JG-0152](JG-0152-action-and-fixture-evidence/README.md) | 用已可见的源码推进编辑和可执行回归 | P0 | 已完成 | JG-0151 |
| [JG-0153](JG-0153-repair-reservation-and-regression-contract/README.md) | 给失败回归保留可执行的下一轮 | P0 | 进行中 | JG-0152 |
| [JG-0154](JG-0154-review-finding-continuation/README.md) | 让机器审查发现进入修复和复验 | P0 | 进行中 | JG-0153 |
| [JG-0155](JG-0155-review-evidence-retention/README.md) | 在审查收缩后保留刚读取的证据 | P0 | 已完成 | JG-0154 |
| [JG-0156](JG-0156-flash-repair-output/README.md) | 给 Flash 定向修复保留编辑输出 | P0 | 已完成 | JG-0153 |
| [JG-0157](JG-0157-compiler-opening-anchor/README.md) | 从编译器标注的开括号修复回归 | P0 | 已完成 | JG-0156 |
| [JG-0158](JG-0158-behavior-before-regression/README.md) | 让缺实现的行为验收进入定向编辑 | P0 | 进行中 | JG-0153 |
| [JG-0159](JG-0159-baseline-regression-delivery/README.md) | 让基线配置交付已登记的回归 | P0 | 进行中 | JG-0158 |
| [JG-0160](JG-0160-rebuild-generated-fixtures/README.md) | 让生成失败的回归使用真实测试夹具 | P0 | 已完成 | JG-0157 |
| [JG-0161](JG-0161-regression-adequacy/README.md) | 搜索回归要能发现原始缺陷 | P0 | 进行中 | JG-0159、JG-0160 |
| [JG-0162](JG-0162-scoped-regression-repair/README.md) | 将外部回归发现交给 Agent Loop | P0 | 已完成 | JG-0161 |
| [JG-0163](JG-0163-final-write-closeout/README.md) | 最后一次写入后的本地验收 | P0 | 已完成 | JG-0162 |
| [JG-0164](JG-0164-fixture-assertion-context/README.md) | 修复测试时保留相邻的样本断言 | P0 | 进行中 | JG-0161、JG-0163 |
| [JG-0165](JG-0165-final-review-decision/README.md) | 用最后一次模型请求做有证据的机器审查 | P0 | 已完成 | JG-0163 |
| [JG-0166](JG-0166-original-regression-evidence/README.md) | 用原始实现的反例核对回归覆盖 | P0 | 已完成 | JG-0165 |
| [JG-0167](JG-0167-current-cold-matrix/README.md) | 当前构建的三模型冷启动对照 | P0 | 已完成 | JG-0166 |
| [JG-0168](JG-0168-cold-budget-calibration/README.md) | 用冷启动回执校准首写前的预算 | P0 | 已完成 | JG-0167 |
| [JG-0169](JG-0169-evidence-to-first-edit/README.md) | 把已读取的证据转为第一次有效编辑 | P0 | 进行中 | JG-0167、JG-0168 |
| [JG-0170](JG-0170-edit-ready-and-repair-reservations/README.md) | 让低预算首写与测试修复用上精确证据 | P0 | 进行中 | JG-0169 |
| [JG-0171](JG-0171-deliver-after-first-edit/README.md) | 从有效局部编辑推进剩余交付与结案 | P0 | 进行中 | JG-0170 |
| [JG-0172](JG-0172-preserve-first-edit-evidence/README.md) | 防止重复发现消耗首写预算 | P0 | 进行中 | JG-0171 |
| [JG-0173](JG-0173-closed-loop-repairs/README.md) | 让格式和编译失败推进到有效修复 | P0 | 进行中 | JG-0172 |
| [JG-0174](JG-0174-portable-first-write/README.md) | 复用局部首写和真实验收证据 | P0 | 进行中 | JG-0173 |
| [JG-0175](JG-0175-finish-recorded-candidates/README.md) | 补齐续作交付与终审 | P0 | 进行中 | JG-0174 |
| [JG-0176](JG-0176-budget-for-regression-delivery/README.md) | 校准回归请求并恢复编译修复现场 | P0 | 进行中 | JG-0175 |
| [JG-0177](JG-0177-scoped-regression-and-search-matrix/README.md) | 搜索冷启动对照与受限回归修复 | P0 | 进行中 | JG-0176 |
| [JG-0178](JG-0178-repair-verified-search/README.md) | 落实搜索终审的回归修复 | P0 | 进行中 | JG-0177 |
| [JG-0179](JG-0179-complete-cold-matrix/README.md) | 完成统一冷启动矩阵和分页回归复核 | P0 | 进行中 | JG-0178 |
| [JG-0180](JG-0180-cli-contract-cost/README.md) | 收敛 CLI 首写和配对修复请求 | P0 | 进行中 | JG-0179 |
| [JG-0181](JG-0181-paging-quality/README.md) | 复用配对修复并推进分页回归 | P0 | 已完成 | JG-0180 |
| [JG-0182](JG-0182-paging-closeout/README.md) | 完成真实分页续作与故障注入 | P0 | 已完成 | JG-0181 |
| [JG-0183](JG-0183-search-recovery/README.md) | 长行搜索续作与预算复核 | P0 | 进行中 | JG-0182 |
| [JG-0184](JG-0184-metered-output-retry/README.md) | 用量回执与续作输入压缩 | P0 | 进行中 | JG-0183 |
| [JG-0185](JG-0185-regression-repair-coverage/README.md) | 回归修复的源码范围 | P0 | 进行中 | JG-0184 |
| [JG-0186](JG-0186-numbered-edit-retry/README.md) | 重复编辑锚点与终审回复 | P0 | 进行中 | JG-0185 |
| [JG-0187](JG-0187-search-mutation-matrix/README.md) | 长行搜索回归故障矩阵 | P0 | 进行中 | JG-0186 |
| [JG-0188](JG-0188-scoped-retry-budget/README.md) | 受限修复重试与终审预算 | P0 | 已完成 | JG-0187 |
| [JG-0189](JG-0189-frozen-search-rerun/README.md) | 三模型长行搜索冷启动复验 | P0 | 已完成 | JG-0188 |
| [JG-0190](JG-0190-regression-repair-reservations/README.md) | 回归续作的输入与输出预留 | P0 | 已完成 | JG-0189 |
| [JG-0191](JG-0191-desktop-and-jiguang-review/README.md) | 桌面评审与吉光同题对照 | P0 | 已完成 | JG-0190 |
| [JG-0192](JG-0192-retain-evidence-through-budget-transitions/README.md) | 预算降级时保留证据与交付机会 | P0 | 进行中 | JG-0191 |
| [JG-0193](JG-0193-action-and-regression-quality/README.md) | 首写恢复与回归检出质量 | P0 | 进行中 | JG-0192 |
| [JG-0194](JG-0194-bounded-repair-context/README.md) | 低额度的定位修复与独立复核上下文 | P0 | 进行中 | JG-0193 |
| [JG-0195](JG-0195-regression-fixture-delivery/README.md) | 在首稿复用可运行的 CLI 测试夹具 | P0 | 进行中 | JG-0194 |
| [JG-0196](JG-0196-repair-and-closeout/README.md) | 原余额下修复终审发现和登记回归 | P0 | 进行中 | JG-0195 |
| [JG-0197](JG-0197-observed-closeout-and-native-repair/README.md) | 可验证的增量终审与原生修复调用 | P0 | 已完成 | JG-0196 |
| [JG-0198](JG-0198-frozen-three-model-matrix/README.md) | 三模型同构建冷启动复验 | P0 | 已完成 | JG-0197 |
| [JG-0199](JG-0199-closeout-reproduction-and-scoped-edit/README.md) | 保留收尾复现证据与定向编辑 | P0 | 已完成 | JG-0198 |
| [JG-0200](JG-0200-retain-added-dependency-during-repair/README.md) | 编译修复保留已验证的依赖签名 | P0 | 已完成 | JG-0199 |
| [JG-0201](JG-0201-ground-cross-layer-behavior-repair/README.md) | 按故障证据定位跨层行为修复 | P0 | 已完成 | JG-0200 |
| [JG-0202](JG-0202-budgeted-quality-and-regression-delivery/README.md) | 预算收紧时交付质量修复和回归 | P0 | 进行中 | JG-0201 |
| [JG-0203](JG-0203-budgeted-complete-review/README.md) | 在预算内保留完整终审证据 | P0 | 进行中 | JG-0202 |
| [JG-0204](JG-0204-closeout-diagnostic-evidence/README.md) | 按实际格式与夹具诊断恢复终审 | P0 | 进行中 | JG-0203 |
| [JG-0205](JG-0205-flash-review-reservation/README.md) | 校准 Flash 完整改动终审的输入预留 | P0 | 进行中 | JG-0204 |
| [JG-0206](JG-0206-compact-paging-fixture/README.md) | 简化分页回归的启动夹具 | P0 | 进行中 | JG-0205 |
| [JG-0207](JG-0207-assertion-caller/README.md) | 将回归修复定位到实际断言调用处 | P0 | 进行中 | JG-0206 |
| [JG-0208](JG-0208-retain-scoped-repair-feedback/README.md) | 定向修复保留编辑拒绝原因 | P0 | 已完成 | JG-0207 |
| [JG-0209](JG-0209-check-format-before-regression/README.md) | 定向交付先确认格式再执行回归 | P0 | 已完成 | JG-0208 |
| [JG-0210](JG-0210-reasoned-first-regression-edit/README.md) | 首次生成定向条件代码时启用推理 | P0 | 已完成 | JG-0209 |
| [JG-0211](JG-0211-calibrate-decoded-review-input/README.md) | 按解码后的消息估算只读终审输入 | P0 | 已完成 | JG-0210 |
| [JG-0212](JG-0212-tight-review-effort/README.md) | 按输出额度设置 Flash 只读终审推理强度 | P0 | 已完成 | JG-0211 |
| [JG-0213](JG-0213-frozen-three-model-recheck/README.md) | 当前构建的三模型两题冷启动对照 | P0 | 已完成 | JG-0212 |
| [JG-0214](JG-0214-ground-requested-tool-source/README.md) | 首次编辑前定位明确提到的工具实现 | P0 | 已完成 | JG-0213 |
| [JG-0215](JG-0215-repair-named-regression-in-budget/README.md) | 在原余额内修复已点名的回归覆盖 | P0 | 已完成 | JG-0213 |
| [JG-0216](JG-0216-limit-grounded-first-edit-effort/README.md) | 已读目标源码时调整 Flash 首写推理强度 | P0 | 已完成 | JG-0214 |
| [JG-0217](JG-0217-calibrate-focused-review-closeout/README.md) | 根据同任务回执估算已验证的局部终审请求 | P0 | 进行中 | JG-0215 |
| [JG-0218](JG-0218-ground-cli-regression-invocation/README.md) | 对齐 CLI 回归的启动示例和失败诊断 | P0 | 已完成 | JG-0216 |
| [JG-0219](JG-0219-prioritize-observed-runtime-failure/README.md) | 优先修复已定位的生产运行失败 | P0 | 进行中 | JG-0218 |
| [JG-0220](JG-0220-retain-runtime-fixture-edit-source/README.md) | 保留回归修复所需的完整源码片段 | P0 | 已完成 | JG-0218 |
| [JG-0221](JG-0221-offline-contract-replay/README.md) | 旧题离线回放与同模型新题对照方案 | P0 | 已完成 | JG-0217、JG-0220 |
| [JG-0222](JG-0222-frozen-paired-evaluation/README.md) | 最小循环与六题配对评估 | P0 | 已完成 | JG-0221 |
| [JG-0223](JG-0223-live-paired-comparison/README.md) | 三模型六题付费配对对照 | P0 | 已完成 | JG-0222 |
| [JG-0224](JG-0224-retain-first-edit-context/README.md) | 保留首笔修改前的发现与预算回执 | P0 | 已完成 | JG-0223 |
| [JG-0225](JG-0225-long-task-context-policy/README.md) | 长任务的模型策略、上下文裁剪与缓存 | P0 | 已完成 | JG-0224 |
| [JG-0226](JG-0226-live-long-task-acceptance/README.md) | 三模型长窗口、缓存与编码效果真实验收 | P0 | 进行中 | JG-0225 |
| [JG-0227](JG-0227-tool-recovery-replay/README.md) | 工具参数与只读探索恢复 | P0 | 已完成 | JG-0226 |
| [JG-0228](JG-0228-prompt-tool-assembly/README.md) | 行业 Agent 对照与 Prompt、工具组装优化 | P0 | 已完成 | JG-0224、JG-0227 |
| [JG-0229](JG-0229-verifiable-first-change/README.md) | 首笔可验证修改与写后及时验收 | P0 | 已完成 | JG-0228 |
| [JG-0231](JG-0231-problem-to-solution/README.md) | 从问题定义到实现方案的自动交接 | P0 | 已完成 | JG-0229 |
| [JG-0232](JG-0232-discovery-recovery/README.md) | 恢复无效目录查询和只读探索 | P0 | 已完成 | JG-0227、JG-0231 |
| [JG-0233](JG-0233-solution-submission-recovery/README.md) | 让方案提交错误可定点修复 | P0 | 已完成 | JG-0231、JG-0232 |
| [JG-0234](JG-0234-diagnostic-solution-repair/README.md) | 回执绑定与方案同轮诊断 | P0 | 已完成 | JG-0233 |

JG-0012 跟踪首阶段真实模型闭环。JG-0007 至 JG-0009 验证本地执行边界，JG-0010 验证协议扩展，JG-0013 收口真实 Rust 项目发现的预算问题。JG-0011 汇总候选构建与发布验收。

JG-0010、JG-0011 和 JG-0015 的剩余事项为 Anthropic 官方验收，按 2026-12-01 的决定暂缓。
OpenAI、DeepSeek 及两平台候选的验收见 [JG-0011](JG-0011-production-evaluation/README.md#启动恢复发布候选)。

## 更新方式

从 [模板目录](_template/README.md) 创建 `JG-NNNN-<slug>/`，使用下一个可用编号并在上表登记。
依赖指验收所需的上游工作。可独立开展的用例准备与源码研究可提前进行。
状态使用「待办」「进行中」「阻塞」「暂缓」「已完成」。验证结果与关键决定记录在任务首页。
可运行的回归见 [评估目录](../../evals/README.md)。
