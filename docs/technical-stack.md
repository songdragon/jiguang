# 技术选型

**状态**　首阶段技术栈已落地

## 主语言

采用 **Rust stable、Edition 2024**。吉光的主要工作是等待模型和工具响应，代码生成速度主要取决于模型、请求和网络。选 Rust 是为了学习并掌握本地 harness 的执行机制，同时用类型表达运行状态、任务事件和不同协议的失败语义。Rust 也适合将 CLI、进程控制和本地存储随一个应用分发。工作区在 `rust-version` 中声明 Rust 1.89。 [Rust Edition Guide](https://doc.rust-lang.org/edition-guide/rust-2024/index.html)

Go 的 goroutine、`context.Context` 和标准库适合快速交付同类 CLI 或网络服务。当前优先级是明确建模状态和控制本地进程，选择 Rust，并用较少的 crate 与串行执行控制实现复杂度。

## 工作台与引擎技术栈

| 问题 | 选型 | 使用方式 |
| --- | --- | --- |
| Cargo workspace | Cargo、Clippy、rustfmt | 13 个 crate，提交 `Cargo.lock`，依赖从实际用到时引入 |
| 异步和取消 | Tokio、`tokio-util::sync::CancellationToken` | 网络、进程、定时取消、有限容量队列；先串行驱动工具 |
| 模型协议 | `reqwest`、rustls、Serde | API 请求和流式解码在适配器中实现；核心只消费归一化事件 |
| 工具参数 | Serde、JSON Schema | Responses 投影工具 schema，反序列化与执行器校验本地契约 |
| 事件和投影 | SQLite、`rusqlite` | 启用 WAL，使用短事务提交事件与任务版本 |
| 文件和进程 | `rustix`、`tokio::process`、Git | 查找文件、限制输出、控制子进程组；文件操作使用父目录描述符及写前校验 |
| 原生工作台 | Ratatui、Crossterm、Axum、SSE | 本地服务管理会话，原生执行器保留各自运行环境 |
| 项目状态 | 独立 SQLite、版本化 JSON、Git 工作树快照 | 保存设计依据、反向依赖和行为验证历史 |
| CLI 与诊断 | `clap`、Serde | 子命令、控制台进度、JSON 状态与事件回放 |
| 测试 | Cargo test、`tempfile`、Fake Provider | 单测覆盖状态和协议，集成测试隔离 Git 仓库，故障注入可重复；真实模型评估显式运行 |

[Tokio 文档](https://docs.rs/tokio/latest/tokio/)、[reqwest 文档](https://docs.rs/reqwest/latest/reqwest/)、[rusqlite 文档](https://docs.rs/rusqlite/latest/rusqlite/)、[Schemars 文档](https://docs.rs/schemars/latest/schemars/)

## 关键取舍

- **直接实现协议适配。** OpenAI 和 DeepSeek 使用各自的 Responses 端点，共用请求、流式解析与本地校验。OpenAI 请求严格工具 schema，DeepSeek 最小路径关闭思考模式。Fake Provider 用可复现的动作验证模型边界。新增 Anthropic Messages 时可复用上下文、工具和事件契约。 [OpenAI Responses API](https://developers.openai.com/api/reference/resources/responses/methods/create)、[DeepSeek Responses API](https://api-docs.deepseek.com/guides/responses_api/)、[Anthropic Messages API](https://platform.claude.com/docs/en/api/messages)
- **用轻量本地存储保存证据。** SQLite 存结构化事件、幂等键和任务投影，独立文件保存体积较大的日志、补丁和报告。持久事件引用已发布的产物，CLI 在同一执行链中提交有界事件批次。
- **直接实现可检查的 agent loop。** Copilot SDK 的允许应用控制循环和会话持久化值得借鉴。Pi 的小工具集、OpenCode 的会话设计和 DeepSeek Harness 的模块划分作为参考。吉光的完成规则、错误分级和恢复行为由自身实现和测试。 [Copilot SDK agent loop](https://github.com/microsoft/copilot-sdk/blob/main/docs/features/agent-loop.md)、[Copilot SDK 会话持久化](https://github.com/microsoft/copilot-sdk/blob/main/docs/features/session-persistence.md)、[Pi 模型层](https://github.com/earendil-works/pi/blob/main/packages/ai/README.md)、[OpenCode 会话层](https://github.com/anomalyco/opencode/tree/dev/packages/core/src/session)、[DeepSeek Harness 架构](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/architecture.md)
- **按发行边界管理许可证。** 仓库采用 Apache-2.0。第三方依赖的许可证与公告义务按实际分发产物核查。 [项目许可证](../LICENSE)

## 模型客户端库

当前两套真实连接共用现有 Responses 适配器。P0-1 先在这个边界完成
[有序 Prompt 设计](p0-1-model-interface.md)的验证。新增第二种协议时建议先试验
`genai`，把它用作单轮 API 客户端。仅需替换 OpenAI Responses 编码和 SSE 时，
优先试验 `async-openai` 的 `responses` feature。吉光负责上下文、执行、恢复与验收。
具体厂商、许可证、Rust 版本和验收要求见 [模型支持清单](model-support.md)。
客户端替换、构建配置与供应链处置见 [可替换 AI 客户端架构](ai-client-architecture.md)。

## 后续选型

桌面端采用原生 GUI，作为与 CLI 平级的独立 Rust package，复用核心与平台。GUI 工具包在进入桌面开发时选定，评估目标平台的窗口生命周期、文本交互和打包能力。若之后需要跨进程共享同一次运行，再设计本地通信和事件订阅。

第二个真实模型协议优先接入 Anthropic Messages。等任务集能量化收益后，再评估摘要、索引检索、模型路由和独立评审。
