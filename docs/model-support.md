# 模型支持清单与 Rust 库选型

**核验日期**　2026-11-29

**范围**　带函数调用的文本模型及本地模型。型号使用相应官方 API 或运行时的 ID。

## 当前吉光支持什么

`demo`、`run`、`resume` 支持 Fake、OpenAI Responses 和 DeepSeek Responses。OpenAI 和 DeepSeek 的 `--model` 目前接受用户提供的 ID，CLI 维护通用协议路径，无模型白名单。

| 接入 | 明确的模型或配置 | 当前证据 |
| --- | --- | --- |
| Fake | 内置正常和提前结束脚本，也可用 `--fake-script` | 两条 demo 和 20 个离线评估已通过 |
| OpenAI Responses | 首轮建议 `gpt-5.4-mini`。官方目录也列出 `gpt-6-luna`、`gpt-6.1-terra`、`gpt-6.2-sol`、`gpt-6.2-astra`，均支持 Responses 函数调用 | 现有适配器通过本地 HTTP/SSE 测试。测试 ID `openai-fixture` 是本地夹具。上列真实 ID 待官方端点逐个验收。 [OpenAI 模型目录](https://developers.openai.com/api/docs/models) · [GPT-5.4 mini](https://developers.openai.com/api/docs/models/gpt-5.4-mini) |
| DeepSeek Responses | `deepseek-flash`、`deepseek-v4-pro`。默认验收候选为 `deepseek-flash` | 本地 HTTP/SSE 测试使用 `deepseek-flash` 作为请求 ID。两款真实模型待官方端点验收。 [DeepSeek 官方端点及模型](https://api-docs.deepseek.com/guides/responses_api/) |

当前项目有**两家真实 API 的接入实现以及一套 Fake 验收**。带具体官方模型 ID、真实服务和工具回合结果的验收记录尚未建立。历史验证见 [JG-0006](tasks/JG-0006-p0-1-model-providers/README.md)。

OpenAI `gpt-5.4-mini` 的默认推理配置为 `none`，`gpt-6-luna` 和 `gpt-6.1-terra` 也可显式使用 `none`。新消息方案选择支持这一配置的模型完成首次工具回合验证。`gpt-6.2-sol` 和 `gpt-6.2-astra` 需要保留相应推理上下文，列入后续回放验收。DeepSeek 的 `deepseek-v4-flash` 是官方仍接受的旧别名，新配置使用 `deepseek-flash`。 [OpenAI 推理配置](https://developers.openai.com/api/docs/guides/reasoning) · [DeepSeek 型号说明](https://api-docs.deepseek.com/quick_start/pricing/)

## 扩展调研范围

以下是官方文档列明的候选型号。评估顺序优先覆盖不同协议和工具回填形态，记录账号、地域和接入方式带来的差异。

| 平台 | API 型号或本地标签 | 建议验证路径 | 吉光状态与验证要点 |
| --- | --- | --- | --- |
| Anthropic | `claude-sonnet-5-5`、`claude-opus-5-5`、`claude-haiku-5-5`、`claude-fable-5-2` | 原生 Messages | 待接入。先用一个 Sonnet 配置验证 `tool_use` / `tool_result`、流式终止和推理块回放。 [Claude 模型](https://platform.claude.com/docs/en/models/overview) · [工具回填](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls) |
| Google Gemini | `gemini-4-neon`、`gemini-4-hydrogen`、`gemini-3.8-flash` | 原生 GenerateContent 或 Interactions | 待接入。验证所选端点的工具 ID、结果配对和 thought signature。首次选用能与 SDK 已实现协议匹配的型号。 [Neon](https://aistudio.google.com/models/neon) · [Hydrogen 工具调用](https://aistudio.google.com/docs/function-calling) · [3.8 Flash](https://aistudio.google.com/docs/models/gemini-3.8-flash) |
| 阿里云 Qwen | `qwen4-max`、`qwen3.8-flash`、`qwen3.7-plus`、`qwen3-coder-flash` | 前三个可验证 Model Studio Responses，Coder Flash 走 Chat Completions | 兼容候选。先验证同一地域和工作区配置下的参数、流式工具调用与回填。 [Model Studio Responses](https://www.alibabacloud.com/help/en/model-studio/compatibility-with-openai-responses-api) · [文本模型目录](https://www.alibabacloud.com/help/en/model-studio/text-generation-model/) |
| Moonshot Kimi | `kimi-k3.1-pro`、`kimi-k3.1-pro-highspeed`、`kimi-k3` | 官方 Responses，也提供 Chat Completions / Messages | 兼容候选。官方 Responses 示例要求把先前输出和匹配的工具结果带入下一轮。 [模型列表](https://platform.kimi.ai/docs/models) · [Responses API](https://platform.kimi.ai/docs/api/responses) |
| Z.ai GLM | `glm-5.3`、`glm-5.3-flash` | GLM-5.3 可验证官方列出的 Responses 或 Chat Completions 路径，Flash 优先 Chat Completions | 待验证。GLM-5.3 的账户计划影响可用协议；这两款需要保留思考配置。 [GLM-5.3](https://docs.z.ai/guides/llm/glm-5.3) · [GLM-5.3-Flash](https://docs.z.ai/guides/vlm/glm-5.3-flash) |
| MiniMax | `MiniMax-M3`、`MiniMax-M3.1-Flash` | 官方 Anthropic-compatible Messages | 待接入。先验证 M3 的文本工具回合，再验证 M3.1 Flash 的强制思考及块回放。 [MiniMax Messages](https://platform.minimax.io/docs/api-reference/text-anthropic-api) |
| xAI Grok | `grok-4.7` | 官方 Responses | 兼容候选。需要验证加密推理项在工具回合中的原样回放。 [Grok 4.7 API](https://docs.x.ai/developers/grok-4-7) |
| 本地 Ollama | `qwen3.5:9b`、`qwen3.5:27b` | Ollama 原生 `/api/chat` | 待接入。记录本机模型标签和运行时版本，用小任务验证实际工具输出。 [Ollama 模型库](https://ollama.com/library/qwen3.5) |

通用 `--endpoint` 可用来尝试 Responses 兼容服务。兼容候选需通过真实服务的工具回合才能列为吉光已验收型号。模型登记以 **provider、端点协议、模型 ID、参数配置** 为单位。同名模型经不同网关或地域时分别记录。常用候选清单随官方生命周期更新。SDK 当中同名 provider 的默认协议也需要核对。例如 `deepseek` 和 `openai_resp` 在 `genai` 中是不同适配器。 [genai 适配器列表](https://docs.rs/genai/latest/genai/adapter/enum.AdapterKind.html)

## Rust 依赖选型

| 选项 | 上游提供的能力 | 对吉光的价值和约束 |
| --- | --- | --- |
| 现有 `reqwest` 适配器 | 吉光现有代码掌控端点、请求 JSON、SSE 终止和预算 | 适合当前两家 Responses。先用它落地显式消息列表，升级面集中在两端的共同协议。 |
| **`genai` 0.7.6**（rust-genai，MIT OR Apache-2.0） | 多厂商客户端，列有 OpenAI Responses、Anthropic、Gemini、DeepSeek、Z.ai、Kimi、Qwen、MiniMax、Ollama 等，并提供工具、流式事件和用量接口 | **扩大多厂商覆盖的首选试验库**。放在 `jiguang-platform` 实现单轮适配。逐项测试所选协议、思考回放、截断工具请求及 Rust 1.89 构建。上游清单采用 Edition 2024，未声明 `rust-version`。 [项目](https://github.com/jeremychone/rust-genai) · [0.7.6 清单](https://github.com/jeremychone/rust-genai/blob/v0.7.6/Cargo.toml) · [流式与工具选项](https://docs.rs/genai/latest/genai/chat/struct.ChatOptions.html) |
| **`async-openai` 0.43.0**（MIT） | 有可单独启用的 `responses` feature、强类型请求和 SSE、兼容端点的自定义请求类型 | **只替换 OpenAI 请求与流式解析时的首选**。DeepSeek、Kimi 等兼容差异仍需验证。上游声明 Rust 1.75，实际依赖解析仍以吉光工具链构建为准。纳入 429 自动重试的预算和可观测性验证。 [项目与 features](https://github.com/64bit/async-openai) · [发行清单](https://docs.rs/crate/async-openai/latest/source/Cargo.toml) |
| `rig-core` 0.47.1（MIT） | 模型和消息接口、厂商适配与模型目录；同项目另有 agent 组件 | 可借鉴模型目录、构造策略与工具类型。该版声明 Rust 1.97.1，高于吉光目前声明的 1.89。采用需要额外评估工具链与依赖边界。 [Rig 项目](https://github.com/0xPlaygrounds/rig) · [发行清单](https://docs.rs/crate/rig-core/latest/source/Cargo.toml) |

**推荐路径。** 先保留 Fake 和现有 Responses 适配，做完 [显式 Prompt 请求](p0-1-model-interface.md)。接入第二种协议时试验 `genai`，优先 Anthropic Messages，其次 Gemini 或 Ollama。若主要痛点是 OpenAI Responses SSE 维护，再单独试用 `async-openai` 的 `responses`。无论选哪条路，吉光继续负责列表组装、工具实际执行、权限、预算、事件、恢复与完成判定。库负责单轮 API 通讯与协议转换。

## 进支持清单的验收标准

1. 构建环境满足吉光声明的 Rust 1.89，锁定选定库版本及适用 features。核查许可证和分发公告。
2. Fake 断言同一份模型请求的顺序和工具回填。HTTP 测试断言实际参数、调用 ID、工具结果、用量以及终止事件正确，并覆盖断流、输出截断和无效工具参数。
3. 以用户配置的账号显式运行固定修复 demo，记录型号、协议、思考配置、日期、退出终局和验证证据。具备持久恢复需求的配置还要验证协议状态能否正确回放。
4. 把完成率、误报完成、用量和耗时记录为吉光的评估数据。官方模型能力、SDK 支持列表和本地 mock 分别作为相关证据。
