# 基础循环与模型适配

## 读改验与模型适配

- 核心组装有序请求，协议适配器负责编码和解码。执行计划通过工具调用、结果回填再进入模型。工具执行、仓库边界、任务状态、验收和预算由吉光控制。原生工具批次保留调用与回填配对关系。 [请求接口](../../p0-1-model-interface.md) · [基础真实模型回执 JG-0001](evidence/0001-deepseek-responses-verification.json) · [工具批次 JG-0003](evidence/0003-deepseek-v4-pro-batch.json)
- 文件读取返回版本，写入与局部编辑校验原版本。保留工作区外部改动，检查未结算副作用，再依据当前快照是否满足所有条件判定完成。仓库报告调用自身收紧的 Git 边界，其他命令按精确 argv 授权。 [Git 边界 JG-0008](evidence/0008-verification.json) · [生产循环](../../production-agent-loop.md)
- V4 Pro 的历史同题 Profile 对照由 4/6 提升到 6/6。DeepSeek Flash Messages V7 在历史 semver 对照通过 3/3，V5 为 1/3。已有 V7 写后恢复实录。 [V4 Pro 对照 JG-0004](evidence/0004-deepseek-v4-pro-profiles.json) · [Flash 源码保留 JG-0037](evidence/0037-semver-ab.json) · [V7 恢复](evidence/0037-v7-real-recovery.json)
- 早期 OpenAI、DeepSeek 的固定任务、公开 Rust 项目和计量证据按当时的模型与构建使用。Anthropic Sonnet 5/5.5 的签名及前缀保留走本地验收，官方端点验收暂缓。 [OpenAI 首轮真实验收](first-live-acceptance.md) · [Sol 公开项目](openai-source-context.md) · [Flash 思考模式](deepseek-flash-thinking.md) · [Messages 与签名](messages-protocol.md)
- 早期发行验证覆盖 macOS 和 Linux aarch64 的构建与本地运行。代码复杂度实践保留可重复的计数方法与原对照。 [发布候选 JG-0011](release-baseline.md) · [复杂度口径 JG-0016](complexity-metric.md)

## CLI 任务与续跑

- `tasks` 从当前工作区按更新时间找回任务，`status` 查看 Task 与 Run，`resume` 在同一任务继续，`revise` 更新任务合同。Responses 的实验 Profile 可将新续跑指令置于历史工具观察之后。旧续跑指令已过时可用 `--clear-input --input`。任务目标、约束和事件仍保留。 [CLI 用法](../../../README.md) · [续作清理回归 JG-0187](evidence/0187-recovery.json)
- 已确认的写入可以在中断后对账。存在明确证据时，可跨模型和跨进程恢复。同一任务版本内已受理的结构化方案继续约束后续编辑与验收。 [写后恢复 JG-0006](evidence/0006-resume-results.json) · [失败回执跨 Run JG-0044](evidence/0044-live-pair.json) · [方案合同 JG-0231](../JG-0235-tool-validation-recovery/solution-contract.md)
- 已登记的单文件格式检查是唯一缺项时，可在明确授权对应 `rustfmt` 命令后本地收尾并复验。缺少模型凭据时，仍可先对账已有中断写入。 [本地恢复 JG-0312](../engineering-acceptance/evidence/0312-local-verification.json)
