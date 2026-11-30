# P0-1 消息、Prompt 和模型接口

**状态**　已实现有序请求和 Responses 成组工具回填。厂商推理状态随 [后续任务](tasks/README.md) 验收。

P0-1 要让人从核心代码和测试中逐轮读出模型收到了什么、调用了哪个工具，以及结果是如何进入下一轮的。Fake、OpenAI、DeepSeek 接受同一份核心请求。客户端装配及依赖边界见 [可替换 AI 客户端架构](ai-client-architecture.md)，模型覆盖和库选型见 [模型支持清单](model-support.md)。

## 1. 运行事实、模型输入与协议

| 层 | 职责 |
| --- | --- |
| 核心运行状态 | 从事件重建任务、工具调用和结果，保留执行 ID、快照与完整验证证据 |
| 核心 Prompt 构建 | 把当前任务、约束、近期观测和缺项反馈组成有序的 `Vec<PromptItem>` |
| 平台适配器 | 把同一份 `ModelRequest` 映射到厂商协议，归一化流式响应与错误 |
| CLI 装配 | 根据用户指定的连接和模型选择适配器，展示过程和运行终局 |

## 2. 类型与接口

```rust
enum PromptItem<'a> {
    Instructions(&'a str),
    Task(&'a Context<'a>),
    ToolCall(&'a ProviderCall),
    ToolResult { call_id: &'a str, result: &'a ToolResult },
    Observation(PriorObservation<'a>),
    Feedback(&'a str),
}

struct ModelRequest<'a> {
    items: Vec<PromptItem<'a>>,
    tools: &'a [ToolSpec],
    max_output_tokens: u64,
}

trait ModelAdapter {
    fn prepare(&self, request: &ModelRequest<'_>) -> Result<Vec<u8>, ModelError>;

    async fn next_turn(
        &mut self,
        prepared: Vec<u8>,
        on_text: &mut impl FnMut(&str),
    ) -> Result<ModelReply, ModelError>;
}
```

- `ToolCall` 和 `ToolResult` 复用现有领域类型。工具定义提供名称、说明和参数 schema，由适配器决定严格模式的编码。
- `ModelReply` 保留工具请求、结束候选、请求用户输入、用量及错误语义。工具意图可保存厂商 `call_id`、原始参数、模型绑定和回放版本。`execution_id` 标识吉光自己的执行和恢复。
- 只有完整且成功结束的模型回复可以交给核心执行。整组调用先验证 ID 和参数，再记录并逐项执行。文本流用于展示。字节预算和发送使用同一个 `prepare` 结果。
- 旧事件和 Fake 脚本可沿用现有 JSON 格式。缺少厂商 ID 或回放范围不同时，使用带信任标记的历史观测。新 Responses 记录在相同回放范围内使用原生配对。

相关实现入口见 [核心模型接口](../crates/jiguang-core/src/model.rs)、[工具意图](../crates/jiguang-core/src/ports.rs) 和 [Responses 适配器](../crates/jiguang-platform/src/providers/responses.rs)。

## 3. 每轮如何构建列表

固定规则由吉光生成。任务目标、用户约束、项目指令、当前快照和验收项组织在有明确边界的任务上下文中。核心按时间顺序插入已提交的工具结果，并在末尾追加缺项反馈。文件内容和工具日志保持工具结果语义。

以读 `src/lib.rs` 为例。首轮只有 `Instructions` 和 `Task`。模型请求 `read_file`，适配器返回 ID `call_1`。核心先记录意图，执行读取，再把调用与执行器返回的代码及哈希作为一条工具记录提交。第二轮的列表如下。

```text
Instructions("先读取目标文件，修改后运行验收")
Task("修复 src/lib.rs，让 18 岁算作成年人")
ToolCall(call_1, read_file, {path: "src/lib.rs"})
ToolResult(call_1, Ok, "pub fn is_adult(age: u8) -> bool { age > 18 }")
```

工具失败也产生同一个 ID 的结果，便于模型修正。整组工具按原始顺序回填，调用项在前，结果项在后，明确标记已跳过的调用。上下文超预算时，以完整原始批次为单位裁剪，保留任务信息和缺项反馈。发送的结果包含工具现有预览和产物引用，完整记录继续用于恢复及任务验收。

## 4. 三种实现如何使用同一份请求

| 实现 | 处理方式 |
| --- | --- |
| Fake | 接收相同 `ModelRequest`，使用现有脚本驱动回复。核心夹具插入带 ID 的记录验证调用与结果的顺序、ID 和实际结果。 |
| OpenAI | 在 Responses 请求中把固定规则映射到 `instructions`，文本映射为 `message`，调用与结果映射为 `function_call` 和 `function_call_output`。P0-1 首次联网验收使用支持函数调用且无额外推理回放要求的配置，优先 `gpt-5.4-mini`。 [OpenAI 工具调用](https://developers.openai.com/api/docs/guides/function-calling) · [GPT-5.4 mini](https://developers.openai.com/api/docs/models/gpt-5.4-mini) |
| DeepSeek | 共用 Responses 编码及终止事件解码，使用自己的端点、凭证和请求参数。P0-1 先验收 `reasoning.effort = "none"`。DeepSeek 忽略并行调用开关，吉光接收完整批次并顺序执行。 [DeepSeek Responses](https://api-docs.deepseek.com/guides/responses_api/) · [工具调用](https://api-docs.deepseek.com/guides/tool_calls/) |

两家第二轮的工具记录编码为相邻的协议项。以下展示只包含一次调用的批次。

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
3. 以已配置账号显式运行同一修复任务。记录 provider、模型 ID、思考配置、终局及验证证据。验收门槛保持吉光的 `Completed` 和 `Blocked` 语义。成组调用验收见 [JG-0003](tasks/JG-0003-tool-batch-runtime/README.md)。多协议适配和推理回放按各自任务推进。
