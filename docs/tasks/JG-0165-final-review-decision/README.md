# JG-0165 用最后一次模型请求做有证据的机器审查

[任务索引](../README.md) · [Flash 原审查回执](../JG-0163-final-write-closeout/evidence/flash-review-events.jsonl) · [已有审查证据投影](../JG-0155-review-evidence-retention/README.md)

## 背景与验收

Flash 对经过五项登记检查的快照做机器审查时，发出了 25,739 字节的请求。模型将最后一步用于读文件，实报 7,232 token 后仍无审查判定。完整差异与验证证据可以直接用于这次判定。

- [x] 仅剩一个请求且可以核对完整差异时，复用只读审查组装。保留原题、全部改动、写前失败和当前验证证据。
- [x] 比较两轮与最后一轮的工具和请求体。验证最后一轮能确认、记录具体回归缺陷或报告证据缺口。
- [x] 验证差异截断、预算不足、工作区变化及越界工具调用，保留可追踪的原因。
- [x] 保存同构建 Flash、GPT 和 GLM 审查的实际预留、用量和终局。桌面输入、输出与评分沿用归档。

## 实现与回放

完整文本差异上的最后一轮审查只接受 JSON 判定。已有明确编辑目标的修复请求、具名文件需要进一步核查的审查、有剩余轮次的探索和原有权限规则继续走相应分支。记录的回归修复请求需要当前快照匹配，写后登记检查仍然决定本地验证状态。确知差异不完整时，最后一轮可在发送前返回 `NeedsInput`。完整差异超出预算时，保留预算终止原因。 [请求选择](../../../crates/jiguang-core/src/run/request.rs) · [请求证据](../../../crates/jiguang-core/src/context.rs)

同一 SHA-256 的归档搜索补丁上，离线对照在旧版本复现最后一步用于列目录。新构建有两个模型请求时仍提供探索工具，只剩一个时发送约 20 KB 的判定请求，保留全部改动、写前行为失败和五项通过记录。回放覆盖接受、当前证据缺口、登记回归发现、快照变化、越界工具、预算不足和截断差异。预算不足与截断场景均未发送模型请求。 [回放](evidence/replay.json) · [复现](evidence/replay.py)

## 真实三模型审查

三个模型在同一构建、同一补丁上运行一次审查，使用 23,000 的任务 token 上限、一次模型请求、2,400 的输出上限。输入估计由各适配器计算。所有已发请求都有供应商回执，执行工具为零。补丁沿用独立评分 6/6 的格式化版本。 [请求与回执](evidence/live.json) · [候选评分与哈希](../JG-0162-scoped-regression-repair/evidence/flash-formatted/grade.json)

| 模型 | 输入预留 | 实报输入 | 实报输出 | 终局 |
| --- | ---: | ---: | ---: | --- |
| GPT-6.2 Sol | 19,587 | 4,684 | 402 | `Completed`，核对长行回归及工具说明 |
| GLM-5.4 | 19,343 | 4,514 | 313 | `Completed`，另外指出嵌入夹具中未使用的占位值 |
| DeepSeek Flash，思考开启 | 9,845 | 4,909 | 2,400 | `BudgetExhausted`，达到输出预留 |
| DeepSeek Flash，思考关闭 | 9,850 | 4,886 | 176 | `NeedsInput`，误将旧修复指令当成当前缺口 |

Flash 的两种思考配置验证了输出限制和证据解释两个不同问题。1M 上下文容量有足够空间。任务本地额度也有余额。关闭思考后，Flash 能返回格式正确的判定，但要求重新确认已经体现在差异中的修改。GPT 与 GLM 的输入预估约为实际值的四倍，下一轮预算标定可使用这些已计量回执。 [Flash 思考开启](evidence/live/flash.jsonl) · [Flash 思考关闭](evidence/live/flash-disabled.jsonl) · [GPT](evidence/live/gpt.jsonl) · [GLM](evidence/live/glm.jsonl)

后续一次 Flash 复测在提示尚未写入构建时发出，实报 5,214 token，仍为 `NeedsInput`。序列化回放发现提示缺失后修正，再加入同一测试在原实现失败的独立证据。真实 Flash 最终用单次请求完成审查。 [相同提示复测](evidence/live/flash-repeat.jsonl) · [带独立反例的最终审查](../JG-0166-original-regression-evidence/README.md)

最终构建通过格式检查、严格 Clippy、254 项 Rust 测试、20 道离线题、4 道写后恢复和 8 个签名 Messages 场景。
