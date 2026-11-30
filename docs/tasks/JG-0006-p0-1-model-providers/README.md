# JG-0006 P0-1 接入三种模型

[任务索引](../README.md) · [最小循环初版](../JG-0001-p0-1-agent-loop/README.md)

## 背景与原因

用户明确 P0-1 应能使用 Fake、OpenAI 和 DeepSeek 驱动同一个最小 agent loop。
此前演示只选择脚本化模型，常规 `run` 已有 OpenAI Responses。
这次让三种模型都能从同一演示入口运行，便于学习和对照。

## 目标与验收

- [x] `demo` 可选择 Fake、OpenAI 或 DeepSeek，复用现有核心循环、工具和验收项。
- [x] Fake 可离线复现正常完成和缺少验证的两条路径。
- [x] OpenAI 和 DeepSeek 分别选用自己的端点、凭证和 Responses 请求配置。
- [x] 通过本地 HTTP SSE 测试验证两套真实适配配置均能完成读取、修改与验证，
  并在后续请求携带之前的工具结果。

## 过程与取舍

1. 保留现有 Fake 实现与 OpenAI Responses。为 DeepSeek 增加独立模型绑定，
   复用 Responses 传输和终止事件解析。旧的 OpenAI 绑定与 `--model` 默认行为继续可用。
2. 将模型选择接入 `demo`，让三种模型使用同一个临时 Git 仓库和同一条验收命令。
   工具历史使用现有的结构化上下文随每轮请求送出。
3. DeepSeek 官方 Responses 忽略并行工具调用选项。请求明确要求每轮一个工具，
   本地校验完整响应，通过现有重试规则处理多个调用。最小路径使用 `reasoning.effort = "none"`。
   [DeepSeek Responses 说明](https://api-docs.deepseek.com/guides/responses_api/)

相关实现见 [CLI 装配](../../../crates/jiguang-cli/src/commands.rs)、
[Responses 适配器](../../../crates/jiguang-platform/src/providers/responses.rs) 和
[HTTP 集成测试](../../../crates/jiguang-cli/tests/responses_demo.rs)。

## 验证与结果

`cargo test --workspace --locked --offline` 的 16 个测试通过，格式检查和 Clippy 通过。
20 个 Fake 离线评估均符合预期，4 个中断用例恢复通过，误报完成 0 个。
本地 HTTP 测试实际启动 CLI，让两种真实适配配置各发送 4 次模型请求与回填历史，
完成 3 次工具操作并通过验收。Fake 用独立脚本验证两种结束状态。

当前环境未配置 `OPENAI_API_KEY` 或 `DEEPSEEK_API_KEY`。官方端点的实际请求可在配置凭证后按
[最小循环演示](../../../README.md#最小循环演示) 运行。后续的有序消息设计和支持调研见 [JG-0007](../JG-0007-model-interface-and-research/README.md)。
