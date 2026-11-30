# JG-0012 P0-1 真实 Agent Loop 端到端验收

[任务索引](../README.md) · [首阶段架构验收](../../ai-client-architecture.md#p0-1-最小可验收闭环) · [评估入口](../../../evals/README.md#真实模型基线)

## 背景与原因

[JG-0001](../JG-0001-real-loop-baseline/README.md) 记录了早期真实模型行为。之后工具批次、模型 Profile、完成证据和恢复路径均有修改。首阶段验收需要在同一候选构建上覆盖架构规定的读改验、过早结束和写后中断。

## 目标与验收

- [x] DeepSeek 官方 Responses 通过普通 CLI `run` 完成单文件修复、首验失败后自主修正、跨文件修改。仓库外验收器核对行为和改动范围。
- [ ] OpenAI 官方 Responses 使用同一候选构建、初始树和验收器复跑上述任务，记录实际配置及结果。
- [x] 确定性反例核对缺验收、证据过期、断流和输出截断。验证 `Blocked` 原因或未执行副作用。
- [x] DeepSeek 官方 Responses 在实际写入后、结果提交前注入中断。同一 Task 开启新 Run，核对原执行 ID、单次写入和独立验收。未知结果反例保留改动及待处理记录。
- [ ] 汇总两条直连官方路径的 Task/Run、有效 Profile、源码和构建标识、预算、回填、diff 和证据引用。生产候选的真实 Rust 项目及独立协议验收见 [JG-0011](../JG-0011-production-evaluation/README.md)。

## 过程与取舍

沿用普通 CLI、已有合成 Git 初始树、显式验收和工件。真实运行由模型自行选工具。使用 Fake 或回环 HTTP 重现确定性反例。每次记录真实模型结果和反例各自的证据；生产候选增加固定版本的真实 Rust 项目。

## 验证与结果

2026-11-30 在 macOS arm64、Rust 1.95.0、工作树构建上，用官方 DeepSeek V4 Pro 与解析后的 `deepseek-v4-pro-v1` 实跑。三题各发出五次模型请求，均通过独立验收和改动范围检查，误报完成为 0。复现题先验失败，随后自主修改并复验成功。写后中断回执确认同一 Task 开启新 Run，写入一次、对账一次并通过独立验收。 [正常运行摘要](evidence/deepseek-responses.json) · [写后恢复摘要](evidence/deepseek-recovery.json)

格式检查、Clippy、36 个 Rust 测试通过。Fake 20/20，误报完成为 0，四个离线中断场景均恢复。HTTP 回环验证了同配置回放及换配置恢复，未知结果在发请求前保持 `Blocked`。完整事件、日志、Git diff 和外部检查结果位于本机 `/private/tmp/jiguang-official-rerun.8QloyjAu/v4-pro` 与 `/private/tmp/jiguang-official-recovery.SLTOZxAu/v4-pro`。

当前执行环境缺少 `OPENAI_API_KEY`，官方 OpenAI 复跑待验。

接入 [取消与截止时间](../JG-0009-cancellation/README.md) 的候选构建完成 DeepSeek 官方 Responses 读改验 3/3，误报完成为 0。复现题先观察验收失败，再自主修改并复验。写后中断以同一二进制复验，原执行 ID 保留，写入一次、对账一次，随后独立验收通过。 [正常运行摘要](evidence/deepseek-responses-cancellation-candidate.json) · [写后恢复摘要](evidence/deepseek-recovery-cancellation-candidate.json)

在通过第二个公开 Rust 发行包的同一候选二进制上，DeepSeek 官方 Responses 再次通过 3/3，包含实际复现失败后修正。写后中断恢复再次通过，原执行只启动一次并对账一次。当前待补的是 OpenAI 官方端点用同一配置口径复跑。 [当前候选回执](evidence/deepseek-responses-current-candidate.json) · [同构建 Messages 真实项目](../JG-0014-cross-project-live-evaluation/README.md)
