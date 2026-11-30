# 生产级 Agent Loop 可行性评估

**核验日期**　2026-11-30。此页区分上游协议、吉光代码现状与真实运行证据。目标行为及扩展点见 [设计文档](production-agent-loop.md)。

## 结论与证据

现有三个 Rust crate 已形成可运行的生产候选。DeepSeek 官方 Flash Messages V5 在两个固定版本的公开 Rust 项目上各有两次单 Run 通过的记录。OpenAI 官方 `gpt-6.2-sol` 在 `semver 1.0.28` 分别通过通用与源码 Profile 的单 Run 独立验收。验收沿用普通 CLI，并由仓库外测试核对改动及结果。Linux aarch64 通过本机原生运行和容器复验。Anthropic Messages 的官方端点验收仍待完成。 [生产候选验收](tasks/JG-0011-production-evaluation/README.md) · [OpenAI 真实项目](tasks/JG-0018-openai-source-context/README.md)

| 项目 | 实施基线 | 可行性与验证方式 |
| --- | --- | --- |
| 模型自主推进 | Fake 20/20。JG-0018 同候选的 OpenAI Responses 与 DeepSeek Messages 各通过三项固定任务。公开 Rust 项目有完成、预算耗尽及跨模型续跑的证据 | 用相同初始树、预算和验收器比较自主推进、成组调用和 Profile。 [当前候选回执](tasks/JG-0018-openai-source-context/README.md#验证与结果) · [早期基线](tasks/JG-0001-real-loop-baseline/README.md) |
| 结构化回放 | 当前请求将 `Context` 序列化为用户消息。解析器校验后丢弃厂商 `call_id` | 改造模型请求和事件 schema 可局部实施。先兼容旧历史与 Fake 脚本，在本地 HTTP 检查真实编码，再跑官方接口。 |
| 独立协议 | OpenAI 和 DeepSeek 共享 Responses 传输 | 以 Anthropic Messages 作为首个独立协议，验证工具结果组、错误和推理块。如果 SDK 无法表达完整终态、用量、重试或回放，直连接入薄适配器。 |
| 提示与工具优化 | 当前使用 Responses 内一份固定的提示词和工具表 | 引入可版本化的模型策略与统一工具目录。收益要靠同模型同题对照，先验证候选，不把官方工具选项或其他项目的收益归于吉光。 |
| 本地执行与恢复 | 工具意图先提交，文件可按工作区状态对账。运行还包含同步扫描，当前覆盖提交与其他编辑器之间存在竞争 | 按 macOS 和 Linux 分别验证。重点覆盖工具组中断、用户并发保存、命令与 Git 行为、取消，以及验收证据失效。 |

## 协议兼容矩阵

以下为上游约束与吉光的实现决策，账户、端点与模型的可用性由实跑记录确认。

| 协议 | 调用、schema 与终止 | 回放与优先验证 |
| --- | --- | --- |
| OpenAI Responses | 原生 `function_call` / `function_call_output` 按 `call_id` 配对。严格模式的 schema 要满足对应约束。只从完整的 `response.completed` 交付调用 | 首次选无需额外推理项的配置。带推理的无状态请求按模型要求回放加密推理项和关联输出。分别测试文本终止、拒绝、截断、缺终态与多调用。 [工具调用](https://developers.openai.com/api/docs/guides/function-calling) · [推理回放](https://developers.openai.com/api/docs/guides/reasoning) |
| DeepSeek Responses | 同类 SSE 终止事件。官方说明忽略 `parallel_tool_calls` 和 `max_tool_calls`，本地应能处理完整的多调用响应 | 端点为无状态。`deepseek-flash` 先验收无思考配置和整轮原生回填，再试独立的思考模式。自定义工具文法作为 profile 候选单独检查。 [Responses 协议和差异](https://api-docs.deepseek.com/guides/responses_api/) |
| Anthropic Messages | Assistant `tool_use` 按 ID 配对 `tool_result`。下一条 user 消息须先放工具结果。流式按内容块拼装，使用消息终止及 `stop_reason` 判定 | Sonnet 5 自适应配置按原序回放签名与加密块。Sonnet 5.5 等要求稳定的请求前缀，涉及系统提示、工具表、历史消息及恢复。裁剪和反馈追加须满足所选模型的约束。 [工具结果](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls) · [前缀校验](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks) |
| DeepSeek 兼容 Messages | 官方提供 `/anthropic/v1/messages`。同样要求相邻的匹配结果组。`is_error` 和禁用并行调用的选项会被忽略 | 可用已经配置的官方 DeepSeek 连接验证第二种 wire 协议和真实模型执行。Anthropic 专属字段与 Claude 型号单独验收。 [DeepSeek Messages 兼容说明](https://api-docs.deepseek.com/guides/anthropic_api) |
| Gemini | 先固定 API 形态。Interactions 与 GenerateContent 有不同的消息及工具结构 | Interactions 可让服务保存状态，或使用无状态 thought steps。签名及结果的配对规则随端点变化，单独设 codec。作为后续适配候选。 [函数调用](https://aistudio.google.com/docs/function-calling) · [Thought signatures](https://aistudio.google.com/docs/thought-signatures) |
| 其他兼容端点、代理和本地模型 | 请求可接受不代表工具参数、流式终止、用量和 schema 均兼容 | 每种协议及配置用相同契约验证。未知能力、无法观测真实重试或无法重放必要状态的配置，应给出明确的诊断。 [支持清单](model-support.md) |

适配器还需归一化鉴权失败、限流、错误体、连接中断、取消、内容过滤、上下文超限、输出截断和缺失用量。重试由核心计数，按实际请求数和剩余预算决定。未知用量保留为未知。可重试的模型请求仍可能产生计费，相关统计应分别记录已知和未知。

## 实现路径与决策条件

| 路径 | 采用条件 | 证明方式 |
| --- | --- | --- |
| 现有 `reqwest` 与 `rustls` 直连 | 维护 OpenAI、DeepSeek 和明确的协议行为。保留可独立构建的回退路径 | 用本地 SSE 重放验证成功终止、断流和错误类型，真实验收验证请求字段和回放。检查目标平台、锁文件、依赖图和编译器版本。 |
| 可选 `genai` 包装器 | 仅负责单轮传输。能获取有效用量和原始有序部件，能辨别截断回合，重试和取消符合预算，目标 Rust 能构建 | 用独立 feature 跑通 Anthropic 的同一组契约。上游变更记录显示回放和截断处理会演进，按锁定版本实测。 [项目](https://github.com/jeremychone/rust-genai) · [变更记录](https://github.com/jeremychone/rust-genai/blob/main/CHANGELOG.md) |
| `async-openai` 专项替换 | OpenAI 协议维护确有收益，且启用 feature 和重试行为可控 | 作为同一协议的候选，实现与直连的请求及终止行为对照。 [上游项目](https://github.com/64bit/async-openai) |
| 采用整套 agent 框架 | 需要证明对账、预算、权限与完成状态仍由吉光掌控 | 当前工作将选型集中在单轮适配。先以 Rust 类型和模块边界约束运行所有权。 |

Aider 把编辑方式作为按模型选择的配置，其公开实验表明不同格式可能显著影响特定模型。吉光据此将编辑说明、格式和工具呈现作为可独立变更的 profile 项。推广候选以吉光的同模型同题实测为准。 [Aider 编辑格式](https://aider.chat/docs/more/edit-formats.html) · [统一 diff 实验](https://aider.chat/docs/unified-diffs.html)

风险最大处依次是恢复后的工具组重建、用户并发写入、阻塞 I/O 的取消，以及各模型接受的原始回放状态。它们需要集成和实机证据。锁文件与声明的 Rust 版本需单独审核，运行当前工具链通过不能确认最低支持版本。实际验收结果随 [任务索引](tasks/README.md) 更新。
