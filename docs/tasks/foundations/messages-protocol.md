# JG-0010 接入独立的 Anthropic Messages 协议

[任务索引](../README.md) · [设计](../../production-agent-loop.md) · [可行性评估](../../agent-loop-feasibility.md)

## 背景与原因

用至少一种独立协议验证扩展点，并对照单轮 SDK 可行性。

## 目标与验收

- [x] 消息邻接、成组 `tool_result`、`is_error` 字段和流式终止通过 HTTP 契约。断流、截断及未闭合块未执行工具。
- [x] 检查可选 SDK，采用薄直连并通过锁定构建。DeepSeek 官方 Messages 的关闭思考配置完成真实模型任务及写后恢复。
- [x] DeepSeek V4 Pro 思考模式原样回放签名块。验证真实任务、进程重启后的同配置恢复、跨协议恢复、私有回放校验和日志隔离。
- [x] Claude Sonnet 5 自适应模式通过本地 HTTP 的签名和加密块原样回放、同配置恢复、换协议恢复及缺失或篡改边界。
- [ ] （暂缓）用独立的 Anthropic 官方连接完成真实任务，核对服务端的错误结果行为，验收原生连接的签名块和恢复行为。

## 过程与取舍

核心与工具执行不使用该协议的类型。

可先用 DeepSeek 官方 Messages 端点验证第二种协议的真实工具回合。DeepSeek 忽略 `is_error` 字段，吉光同时在工具结果内容中保留状态。Claude、推理签名和 `is_error` 行为按 Anthropic 原生配置另行验收。 [DeepSeek Messages 兼容说明](https://api-docs.deepseek.com/guides/anthropic_api/)

检查了 [`genai` 0.7.6 的发送和接收实现](https://docs.rs/crate/genai/0.7.6/source/src/adapter/adapters/anthropic/)。其标准 `ToolResponse` 只编码 ID 和内容。添加 `is_error` 需要自行构造协议字段。接收器还会在 `message_stop` 时收集尚未结束的工具块，公开的收集结果不携带该块是否被截断。首轮选用现有 HTTP 依赖实现薄直连，按 `content_block_stop` 和 `message_stop` 同时校验，保留错误结果和实际用量。

首轮使用显式关闭思考的配置。现有 DeepSeek V4 Pro Messages 可通过 `--thinking enabled` 选择私有回放模式。模式固定在持久化的模型绑定里。签名与原始思考块在受文件权限约束的私有目录存储。签名缺失、工具块截断或整轮终止缺失时先拒绝该模型回合。跨协议只重建任务和工具事实。 [私有回放设计](../../production-agent-loop.md#messages-思考回放设计)

Anthropic 原生签名候选使用 `claude-sonnet-5 --thinking adaptive`，保留模型可能返回的空思考正文与签名、加密内容块以及它们与工具调用的原有顺序。模式沿用现有私有回放和持久化绑定。Sonnet 5.5 会额外校验请求前缀且拒绝直接关闭思考，前缀管理登记为 JG-0015。 [Claude 思考模式](https://platform.claude.com/docs/en/build-with-claude/thinking) · [前缀兼容任务](README.md#读改验与模型适配)

初次实跑中，V4 Pro 在跨文件题给出 67 字符的 SHA-256 参数，工具将其判为冲突。文件工具现在先判断摘要格式。格式无效的参数作为可回填错误，模型可以继续修正。已通过格式检查但与当前文件不匹配的摘要仍触发冲突。

Flash 通用配置两次在复现题请求 `ls -la`，停在待授权。Messages 的 Flash 定向配置提供只读目录发现、直接调用配置验收的提示，在没有命令授权时隐藏通用命令工具。切换协议的恢复有一次重复编辑提议被前置条件拦下。恢复首轮现在提示模型先按对账结果检查当前工作区和运行验收，需要继续改动时重新读取当前文件。 [调整前 Flash](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0010-messages-adapter/evidence/pre-adjustment-flash.json) · [调整前跨协议恢复](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0010-messages-adapter/evidence/pre-adjustment-cross-protocol-recovery.json)

## 验证与结果

2026-11-30 在 macOS arm64、Rust 1.95.0、锁定依赖的同一工作树构建上实跑官方 DeepSeek Messages。三道合成 Git 任务分别验证单文件修复、先复现失败再修复、跨文件修改。模型自行选取动作，外部验收独立核对行为和改动范围。各组误报完成均为 0。 [官方实跑证据](evidence/0010-official-loop.json)

| 模型及实际 Profile | 通过 | 有效工具调用 | 已知 token | 累计耗时 |
| --- | ---: | ---: | ---: | ---: |
| V4 Pro · `deepseek-v4-pro-v1` | 3/3 | 14/15 | 39,403 | 31.856 秒 |
| Flash · `baseline-v1` | 2/3 | 8/10 | 21,083 | 11.541 秒 |
| Flash · `deepseek-flash-messages-v1` | 3/3 | 16/16 | 37,431 | 15.269 秒 |

Flash 两组使用相同初始 Git 树、预算和验收器。通用配置复现了待授权停顿，定向配置的三个任务均使用只读发现。定向组总用量及耗时包含完成额外一题的开销。样本覆盖这三道任务。

用 SQLite 触发器中断结果提交。官方 V4 Pro 在 Messages 上恢复和切换到 Responses 恢复均通过独立验收，各有一次实际写入和一次对账。回环夹具检查了两种协议共六个场景。Messages 同配置恢复保留三个原 ID 和顺序，回填成功、对账成功、跳过。跨协议请求只包含可移植观测。未知内容两路均在发请求前阻塞并保留用户修改。 [恢复与协议证据](evidence/0010-recovery.json)

此轮关闭思考配置的格式检查、Clippy 和 39 个 Rust 测试通过。Fake 评估 20/20，误报完成为 0，四个离线中断场景均符合预期。

### 思考模式复验

独立 HTTP 探测确认工具回合返回带签名的 `thinking` 和 `tool_use`。流式探测收到思考增量、签名增量、块结束和整轮结束。一次非流式探测省略思考块也接续成功。正式实现始终回填完整内容。 [探测回执](evidence/0010-thinking-probe.json) · [Messages 流式协议](https://platform.claude.com/docs/en/build-with-claude/streaming)

最终工作树构建用官方 V4 Pro、思考模式和每回合 6,000 输出 token 的预算实跑三题。三题均通过独立验收和改动范围检查，误报完成为 0。工具批次共关联 14 个含签名的私有回合。按引用逐项核对内容摘要和文件权限。签名未出现在公开事件、普通产物或 CLI 日志。

官方写后中断在新进程中恢复，同模式和切换到 Responses 两条路径均通过独立验收，各发生一次实际写入和一次对账。七个回环场景通过。同模式恢复逐块核对思考、签名、文本、调用 ID 和结果顺序。回放文件缺失或修改时，同配置在发请求前阻塞，换协议后能用持久事实继续。未签名和断流回合均未执行工具，也未写私有回放。 [思考模式实跑与恢复回执](evidence/0010-thinking-runtime.json)

最新构建通过格式检查、锁定 Clippy、39 个 Rust 测试及 Fake 评估 20/20。四个离线中断场景均符合预期。Anthropic 原生服务验收仍待当前环境提供 `ANTHROPIC_API_KEY`。

自适应候选在 macOS arm64 与 Fedora aarch64 各通过 7 个本地 HTTP 恢复用例。捕获的恢复请求保留空正文和签名、加密思考块、文本与工具调用的顺序。工具结果按原 ID 紧邻回填，跳过的调用标记 `is_error`。缺失或篡改的私有记录在发请求前阻止同配置回放，换协议后可根据账本继续。未签名和截断的回合执行零工具。两平台各通过 57 个 Rust 测试和 20 个 Fake 评估。macOS 的同一候选二进制再次通过 DeepSeek 官方签名写后恢复，原写入一次、对账一次。Anthropic 服务端验收待环境提供凭据。 [候选回执](evidence/0010-anthropic-adaptive-fixture.json) · [复跑命令](../../../evals/README.md#真实模型基线)
