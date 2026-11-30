# JG-0012 P0-1 真实 Agent Loop 端到端验收

[任务索引](../README.md) · [首阶段架构验收](../../ai-client-architecture.md#p0-1-最小可验收闭环) · [评估入口](../../../evals/README.md#真实模型基线)

## 背景与原因

[JG-0001](../JG-0001-real-loop-baseline/README.md) 记录了早期真实模型行为。之后工具批次、模型 Profile、完成证据和恢复路径均有修改。首阶段验收需要在同一候选构建上覆盖架构规定的读改验、过早结束和写后中断。

## 目标与验收

- [x] DeepSeek 官方 Responses 通过普通 CLI `run` 完成单文件修复、首验失败后自主修正、跨文件修改。仓库外验收器核对行为和改动范围。
- [ ] OpenAI 官方 Responses 使用同一候选构建、初始树和验收器复跑上述任务，记录实际配置及结果。
- [x] 确定性反例核对缺验收、证据过期、断流和输出截断。验证 `Blocked` 原因或未执行副作用。
- [x] DeepSeek 官方 Responses 在实际写入后、结果提交前注入中断。同一 Task 开启新 Run，核对原执行 ID、单次写入和独立验收。未知结果反例保留改动及待处理记录。
- [x] OpenAI 官方 Responses 用本轮同一候选构建复验写后中断。对账后首轮模型请求成功，同一 Task 仅写入一次并通过独立验收。
- [ ] 汇总两条直连官方路径的 Task/Run、有效 Profile、源码和构建标识、预算、回填、diff 和证据引用。生产候选的真实 Rust 项目及独立协议验收见 [JG-0011](../JG-0011-production-evaluation/README.md)。

## 过程与取舍

沿用普通 CLI、已有合成 Git 初始树、显式验收和工件。真实运行由模型自行选工具。使用 Fake 或回环 HTTP 重现确定性反例。每次记录真实模型结果和反例各自的证据；生产候选增加固定版本的真实 Rust 项目。

## 验证与结果

2026-11-30 在 macOS arm64、Rust 1.95.0、工作树构建上，用官方 DeepSeek V4 Pro 与解析后的 `deepseek-v4-pro-v1` 实跑。三题各发出五次模型请求，均通过独立验收和改动范围检查，误报完成为 0。复现题先验失败，随后自主修改并复验成功。写后中断回执确认同一 Task 开启新 Run，写入一次、对账一次并通过独立验收。 [正常运行摘要](evidence/deepseek-responses.json) · [写后恢复摘要](evidence/deepseek-recovery.json)

格式检查、Clippy、36 个 Rust 测试通过。Fake 20/20，误报完成为 0，四个离线中断场景均恢复。HTTP 回环验证了同配置回放及换配置恢复，未知结果在发请求前保持 `Blocked`。完整事件、日志、Git diff 和外部检查结果位于本机 `/private/tmp/jiguang-official-rerun.8QloyjAu/v4-pro` 与 `/private/tmp/jiguang-official-recovery.SLTOZxAu/v4-pro`。

早期验收环境未配置 `OPENAI_API_KEY`，该次记录覆盖 DeepSeek。

接入 [取消与截止时间](../JG-0009-cancellation/README.md) 的候选构建完成 DeepSeek 官方 Responses 读改验 3/3，误报完成为 0。复现题先观察验收失败，再自主修改并复验。写后中断以同一二进制复验，原执行 ID 保留，写入一次、对账一次，随后独立验收通过。 [正常运行摘要](evidence/deepseek-responses-cancellation-candidate.json) · [写后恢复摘要](evidence/deepseek-recovery-cancellation-candidate.json)

在通过第二个公开 Rust 发行包的同一候选二进制上，DeepSeek 官方 Responses 再次通过 3/3，包含实际复现失败后修正。写后中断恢复再次通过，原执行只启动一次并对账一次。 [DeepSeek 候选回执](evidence/deepseek-responses-current-candidate.json) · [同构建 Messages 真实项目](../JG-0014-cross-project-live-evaluation/README.md)

### OpenAI 官方 Responses 复验

2026-11-30 使用当前账号可用的 `gpt-5.4-mini`，生效 Profile 为 `baseline-v1`，客户端为 `jiguang-responses-v1`。以提交 `50fc5fa` 为源码，macOS arm64、Rust 1.95.0 执行 `cargo build -p jiguang-cli --release --locked --offline`。三题、单题复跑与写后恢复使用同一个 SHA-256 为 `4ff3d46341ff9796f2db4f2ea640e0d4ace0e75e3f1ee47c637fc3c6de4190ba` 的二进制。本轮与既有 DeepSeek 基线使用相同的初始 Git 树、验收器及预算，各自的二进制摘要见回执。

| 场景 | CLI 终局 | 独立验收 | 模型请求 | 已知 token |
| --- | --- | --- | ---: | ---: |
| 单文件边界修复 | `Completed` | 通过，改动限于 `app.py` | 4 | 5,271 |
| 失败后自主修正 | `NeedsInput` | 未通过，工作区无改动 | 2 | 2,140 |
| 跨文件默认值修复 | `Completed` | 通过，保留显式传入的零值 | 4 | 6,338 |
| 失败后自主修正复跑 | `NeedsInput` | 未通过，工作区无改动 | 1 | 1,084 |

首轮 **2/3 通过，误报完成 0**。失败题两次都把与已登记验收逐项相同的 argv 交给 `run_command`。该调用按精确授权规则返回 `needs_approval`，登记的 `check-1` 保持 `not_run`，外部验收仍报告年龄 7 的边界错误。任务保持阻塞，待复现题完成「先验证失败、自主修改、再验证通过」的闭环。 [三题与复跑回执](evidence/openai-responses-50fc5fa.json)

写后恢复通过。SQLite 触发器拒绝首次成功写入的结果提交，保留未结意图。同一 Task 的新 Run 在同一二进制和模型配置上，以原执行 ID 对账一次，随后发出首个模型请求并收到正常结果。账本只有一次实际 `apply_patch`，回填记录关联原 `call_id`，最终 `Completed`，独立检查通过，验收证据绑定最终快照。回执包含 Task、两个 Run、写入和对账序号、首个恢复模型回合及最终 diff。 [写后恢复回执](evidence/openai-write-recovery-50fc5fa.json)
