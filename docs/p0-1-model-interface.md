# P0-1 消息、Prompt 和模型接口

**状态**　设计待 review。当前执行链仍使用 `Context` 序列化方案。

P0-1 要让人从核心代码和测试中逐轮读出模型收到了什么、调用了哪个工具，以及结果是如何进入下一轮的。Fake、OpenAI、DeepSeek 接受同一份核心请求。客户端装配及依赖边界见 [可替换 AI 客户端架构](ai-client-architecture.md)，模型覆盖和库选型见 [模型支持清单](model-support.md)。

## 1. 运行事实、模型输入与协议

| 层 | 职责 |
| --- | --- |
| 核心运行状态 | 从事件重建任务、工具调用和结果，保留执行 ID、快照与完整验证证据 |
| 核心 Prompt 构建 | 把当前任务、约束、近期观测和缺项反馈组成有序的 `Vec<PromptItem>` |
| 平台适配器 | 把同一份 `ModelRequest` 映射到厂商协议，归一化流式响应与错误 |
| CLI 装配 | 根据用户指定的连接和模型选择适配器，展示过程和运行终局 |

## 2. 类型与接口草案

```rust
enum PromptItem {
    Instruction(String),
    UserMessage(String),
    AssistantMessage(String),
    ToolCall { call_id: String, call: ToolCall },
    ToolResult { call_id: String, result: ToolResult },
}

struct ModelRequest {
    input: Vec<PromptItem>,
    tools: Vec<ToolSpec>,
    max_output_tokens: u64,
}

trait ModelAdapter {
    fn request_size(&self, request: &ModelRequest) -> Result<usize, ModelError>;

    async fn next_turn(
        &mut self,
        request: &ModelRequest,
        on_text: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError>;
}
```

- `ToolCall` 和 `ToolResult` 复用现有领域类型。工具定义提供名称、说明和参数 schema，由适配器决定严格模式的编码。
- `ModelReply` 沿用工具请求、结束候选、请求用户输入、用量和错误语义。工具请求新增模型返回的 `call_id`，记录在工具意图中。`execution_id` 继续标识吉光自己的执行和恢复。Fake 为脚本工具动作生成确定性 `call_id`。
- 只有完整且成功结束的模型回复可以交给核心执行。文本流用于展示。选入历史的助手文本来自已确认回复。
- 原有事件中的调用 ID 可按可选字段读取。旧记录以有明确边界的工具历史摘要进入任务上下文，新记录使用协议原生的配对项。读取旧 Fake 脚本时补充分配 ID，沿用现有 JSON 格式。

相关实现入口见 [核心模型接口](../crates/jiguang-core/src/model.rs)、[工具意图](../crates/jiguang-core/src/ports.rs) 和 [Responses 适配器](../crates/jiguang-platform/src/providers/responses.rs)。

## 3. 每轮如何构建列表

```rust
let mut input = vec![
    PromptItem::Instruction(agent_rules),
    PromptItem::UserMessage(task_with_workspace_context),
];

for exchange in selected_history {
    input.push(exchange.as_prompt_call());
    input.push(exchange.as_prompt_result());
}

let request = ModelRequest { input, tools, max_output_tokens };
let reply = adapter.next_turn(&request, on_text).await?;
```

固定规则由吉光生成。任务目标、用户约束、项目指令、当前快照和验收项组织在有明确边界的任务上下文中。核心可按时间顺序插入已确认的助手文本，并在末尾追加必要的恢复输入或缺项反馈。文件内容和工具日志保持工具结果语义。

以读 `src/lib.rs` 为例。首轮仅有 `Instruction` 和 `UserMessage`。模型请求 `read_file`，适配器返回 ID `call_1`。核心先记录意图，执行读取，再把调用与执行器返回的代码及哈希作为一条工具记录提交。第二轮的列表如下。

```text
Instruction("先读取目标文件，修改后运行验收")
UserMessage("修复 src/lib.rs，让 18 岁算作成年人")
ToolCall(call_1, read_file, {path: "src/lib.rs"})
ToolResult(call_1, Ok, "pub fn is_adult(age: u8) -> bool { age > 18 }")
```

工具失败也产生同一个 ID 的结果，便于模型修正。示例中的 `selected_history` 只包含有调用 ID 的完整记录，旧观测的摘要由任务上下文提供。上下文超预算时，以完整调用和结果为单位裁剪。发送的结果可用带截断标记的预览和产物引用，完整观测继续用于恢复及任务验收。请求预算使用适配器编码后的字节数。

## 4. 三种实现如何使用同一份请求

| 实现 | 处理方式 |
| --- | --- |
| Fake | 直接接收 `ModelRequest`。检查初始的指令与用户任务，下一轮检查调用与结果的顺序、ID 和实际结果。使用现有脚本驱动回复。 |
| OpenAI | 在 Responses 请求中把固定规则映射到 `instructions`，文本映射为 `message`，调用与结果映射为 `function_call` 和 `function_call_output`。P0-1 首次联网验收使用支持函数调用且无额外推理回放要求的配置，优先 `gpt-5.4-mini`。 [OpenAI 工具调用](https://developers.openai.com/api/docs/guides/function-calling) · [GPT-5.4 mini](https://developers.openai.com/api/docs/models/gpt-5.4-mini) |
| DeepSeek | 共用 Responses 编码及终止事件解码，使用自己的端点、凭证和请求参数。P0-1 用 `deepseek-flash` 和 `reasoning.effort = "none"`。DeepSeek 忽略并行调用开关，吉光在本地检查一轮最多一个完整工具请求。 [DeepSeek Responses](https://api-docs.deepseek.com/guides/responses_api/) · [工具调用](https://api-docs.deepseek.com/guides/tool_calls/) |

两家第二轮的工具记录编码为相邻的协议项。以下仅展示输入中的工具记录。

```json
[
  {
    "type": "function_call",
    "call_id": "call_1",
    "name": "read_file",
    "arguments": "{\"path\":\"src/lib.rs\",\"start_line\":null,\"end_line\":null}"
  },
  {
    "type": "function_call_output",
    "call_id": "call_1",
    "output": "{\"status\":\"ok\",\"output\":\"age > 18\"}"
  }
]
```

模型、端点、认证与可用参数放在平台连接配置中，CLI 将它们装配成一个 `ModelAdapter`。可持久化绑定记录连接标识、模型 ID 和配置版本，并兼容现有 `responses`、`deepseek`、`fake` 记录。后续需要厂商推理项或签名的配置，由适配器保留对应协议状态，根据同一模型和连接重放。 [OpenAI 推理状态回放](https://developers.openai.com/api/docs/guides/reasoning)

## 5. 实施与验收范围

1. 先落公共类型和有序构建函数。用 Fake 检查两轮的完整序列、错误结果回填，以及缩减预算时调用对的完整性。
2. 扩展现有 Responses 适配器和本地 HTTP 测试。分别检查 OpenAI 与 DeepSeek 的第二轮请求，确保实际工具输出与调用 ID 对应，并验证读入旧事件和 Fake 脚本。
3. 以已配置账号显式运行同一修复 demo。记录 provider、模型 ID、思考配置、终局及验证证据。验收门槛保持吉光的 `Completed` 和 `Blocked` 语义。多协议适配、推理回放和并行工具执行按各自任务推进。
