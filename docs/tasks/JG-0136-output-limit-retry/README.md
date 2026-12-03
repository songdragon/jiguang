# JG-0136 修复输出截断重试与可见源码重复读取

[任务索引](../README.md) · [上轮实测](../JG-0135-scoped-paths-and-bindings/README.md)

## 背景与验收

上轮 Flash 通过回执校准获得了第二轮请求，但两次响应均用尽输出额度，未形成可执行编辑。GPT 进入 CLI 接线修复后仍多次读取已持有的源码，花掉预算而没有写入。冻结桌面复盘也提出依据当前送模源码判断重复，允许找回被压缩的行。 [冻结复盘](../JG-0073-blind-self-development/evidence/discussion-zcode.md) · [上轮 Flash 回执](../JG-0135-scoped-paths-and-bindings/evidence/official-v2/deepseek-search/receipt.json)

- [x] Messages 和 Responses 能识别供应商明确返回的输出上限，保留用量并丢弃该轮所有候选操作。
- [x] Flash 缺失定义修复在输出截断后保留诊断、文件版本和编辑工具。下一次请求关闭思考，直接提交编辑。已登记检查仍在实际写入后执行。
- [x] CLI 接线保留完整可见行的覆盖范围。批次中的重复读取可以跳过，包含不可见行的读取和合规写入继续执行。
- [x] 用有限的正式续作观察修复是否写入，并用原评分器独立评估。全题从初始树的通过率仍按三模型冷启动矩阵记录。

## 实现

协议适配器把明确的输出截断转为 `output_limit`。运行时结算真实用量，并能从上个版本保存的两种截断错误恢复语义。同一任务修订、模型配置和工作区快照的续作保留上次截断状态。对于 Flash 的缺失定义编辑，下一轮投影改用直接编辑模式。模式切换由 DeepSeek 厂商和 Flash 模型标识控制，官方端点的预算校准沿用原条件。普通提案错误、超时和上下文窗口错误沿用各自的处理。

Responses 的 CLI 接线请求根据实际投影中的编号行计算覆盖。工具标准化先检查目标与行号，然后仅移除可见集合覆盖了整个请求区间的读取。读到被裁剪行时仍允许执行。若模型一批只请求已可见的行，反馈提示使用已有版本或读取遗漏范围。

## 验证

实际隔离检查点的本地回放把带完整候选编辑的响应标记为输出截断，记录输入 2,121、输出 3,500 token。吉光没有执行该轮候选操作。第二轮保留相同的诊断、文件版本和工具，切换到直接编辑。本地夹具提供的编辑写入一次，登记编译和行为检查通过。GPT 跳过了已可见的 1 至 3 行，保留了尚有不可见行的扩大读取及两处合规写入，行为和质量检查通过。两份原检查点在回放后均保持原样。 [回放结果](evidence/replay.json) · [回放脚本](evidence/replay.py)

最终构建通过格式检查、严格 Clippy、227 项 Rust 测试、20/20 离线评估、4/4 写后恢复和签名 Messages 回放。桌面成绩沿用原冻结结果。 [离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json) · [桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 同一构建的官方续作

在冻结任务的既有检查点上，用同一二进制续作。三个模型均未写入，独立评分 **0/3**，每个评分均在交付范围门槛结束。正式任务合计实报 **20,930 token**。GLM 有一个请求缺少完整用量回执，账本为该请求预留 11,882 token。预留值只用于运行预算。 [检查点清单](evidence/official-plan.json)

| 模型 | 实报 token | 观察 |
| --- | ---: | --- |
| GPT-6.2 Sol | 7,597 | 两次请求均维持 14,756 字节。模型重复读取注册但尚未创建的回归文件，读取失败使后续工具跳过。 |
| DeepSeek Flash | 10,215 | 从旧版输出截断续作时返回了工具提案，预校验发现仍有未定义引用。下一次思考轮达到 3,500 token 输出上限，账本记为 `output_limit` 并保留实报输入回执。直接编辑重试只用了 146 输出 token，仍保留了未定义引用，因此未执行。 |
| GLM-5.4 | 3,118 | 默认思考关闭的绑定收到 thinking 块，运行停止。显式启用思考的续作在本地参数校验阶段停止，未发送请求。 |

[GPT 回执](evidence/official/openai-events/receipt.json) · [Flash 回执](evidence/official/deepseek-search/receipt.json) · [GLM 回执](evidence/official/glm-search/receipt.json)

对智谱 Messages 端点做了两条最小工具调用探针。思考开关均获 HTTP 200 并返回工具调用，两条都未出现 thinking 块，合计实报 340 token。最小请求未复现正式任务收到的块，尚未确认思考内容的签名与后续回填规则。 [接口探针结果](evidence/glm-protocol.json) · [本地参数校验](evidence/glm-thinking-preflight.log)

下一轮按这三条不同的失败路径验证。GPT 把已确认缺失的登记文件标为待创建，在当前接线阶段从读取候选移除该路径。Flash 扩充定义插入位置和可复用 helper 的版本源码，再度量第一个通过编译的写入。GLM 先验证兼容端点的思考块形状与回填要求，再选择独立适配方式。

当前快照的待创建事实、模块锚点和三模型续作见 [JG-0137](../JG-0137-current-edit-anchors/README.md)。
