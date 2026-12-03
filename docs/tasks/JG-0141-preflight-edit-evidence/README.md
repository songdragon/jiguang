# JG-0141 在调用模型前准备可编辑的验收证据

[任务索引](../README.md) · [上一轮官方续作](../JG-0140-verification-context/README.md)

## 背景与验收

Flash 已取得格式和 Clippy 诊断，仍重跑现有检查并补读。GLM 已经取得搜索实现和工具说明的检索命中，仍请求整文件。目标是把这两条真实续作的首次付费请求用在实现上，并及时发现半成品补丁。

- [x] 用冻结的两份真实检查点复现首个请求，实际确认显示的文件、编号行、版本前置条件、输出模式和工具清单。
- [x] Flash 和 GLM 各自用官方端点实际提交一处带当前前置条件的写入，写后执行登记验收。
- [x] 区分公开行为、编译、格式、质量、回归和完整独立评分。保留 GPT 当前已通过的分页补丁和机器审查结果。
- [x] 验证定向修复请求不能在预算不足时降级成只剩少量输出的大历史请求。

## 实现

当前任务快照已有失败证据时，从现有编译诊断的路径和行号、明确文件内的唯一搜索命中、同版本已读源码中选择有限范围。必要的读取先作为本地只读工具执行。请求序列化后，每个所需范围都必须在源码视图中连续可见，才会将一轮响应限定为任务内带前置条件的编辑。缺失源码和未完成的签名恢复继续走原有分支。完成首次编辑后，使用原登记验收收集真实结果。

Flash 的定向编辑使用已有的关闭 thinking 的请求形式，即使同时提供 `request_input`。对官方 BigModel GLM-5.4 的无私有重放绑定，流解析接受不需要回传的 `thinking` 块，并丢弃其中的内容，继续解析完整工具结果和用量。其他绑定沿用各自的签名、内容和工具边界。

对能定位到任务源码的当前编译失败，下一轮保留编译诊断，避免同时重放行为、格式、质量、回归中的同一错误。缺失函数时同时准备现有声明区和调用区。小范围语法修复保留至少 768 输出 token。可直接编辑的请求无法满足输入和输出预算时，运行时保留这次请求的预算失败，避免退回到只能分到 39 输出 token 的大请求。

## 付费前回放

| 检查点 | 运行时新增本地读取 | 实际送模证据 |
| --- | --- | --- |
| Flash 搜索 | `tools.rs` 第 508–540 行 | 发送同版本的前 94 行和调用区。关闭 thinking，提供 `edit_file` 和 `request_input`。 |
| GLM 搜索 | `tool_specs.rs` 第 21–34 行 | 两个文件均有精确编号源码和 SHA-256，提供 `apply_patch` 和 `request_input`。 |
| 写后编译诊断 | Flash 补读错误附近，GLM 补读调用区和模块起点 | 回放只附当前编译诊断，保留其它验收要求。 |

[首写回放脚本](evidence/replay.py) · [首写证据](evidence/replay.json) · [编译修复回放](evidence/compiler-replay.json)

## 官方续作

第一版在真实工作区完成了本地读取。Flash 请求耗尽 4,200 输出 token，服务商实报 7,862 token。GLM 端点返回了思考块，旧解析器中止，未取得实耗，吉光本地预留 9,100 token。GPT 的试探审查受本地请求字节上限拦截，未发请求。

随后用同一候选构建验证三组，Flash、GLM 回到各自上一轮无新写入的检查点，GPT 从已通过独立评分的分页补丁续作机器审查。

| 模型 | 实报 token | 首写与验收 |
| --- | ---: | --- |
| DeepSeek Flash | 9,502 | 第一条请求实际写入 `tools.rs`，其中输出 1,647 token。登记编译抓到重复的尾表达式，其余检查也未通过。 |
| GLM-5.4 | 3,505 | 第一条请求实际写入 `tool_specs.rs` 和 `tools.rs`。格式通过，编译缺少新辅助函数，未交付回归测试。 |
| GPT-6.2 Sol | 6,879 | 两次审查请求做了七个只读工具调用。独立评分仍通过六项，补丁哈希与上一轮相同。运行在审查的两请求上限停下，未记录 `Completed`。 |

只读回放和官方续作都用了原冻结题面、工作区起点与评分规则。Flash、GLM 的两次首次写入产生了新工作树差异，两者仍未通过独立范围检查和完整评分。

[构建与检查点](evidence/plan.json) · [Flash 首写](evidence/focused/deepseek-search/receipt.json) · [GLM 首写](evidence/focused/glm-search/receipt.json) · [GPT 审查](evidence/focused/openai-events/receipt.json) · [GPT 独立评分](evidence/focused/openai-events/grade.json)

## 编译修复

在真实半成品上续作。首版编译聚焦的 Flash 预算分配仍回退到 20,586 字节历史请求，只留下 39 输出 token。该请求实报 5,580 token，未写入。GLM 发送 12,993 字节的定位请求，实报 3,720 token，写入后改坏了一个现有方法名，仍未通过编译。

[Flash 退回历史请求的回执](evidence/compiler/deepseek-search/receipt.json) · [GLM 写后编译失败回执](evidence/compiler/glm-search/receipt.json)

保留同一份 Flash 编译失败检查点、同一 7,200 token 上限。最终构建送出 10,958 字节，给输出预留 1,593 token。真实回复使用 3,066 输入和 100 输出 token，成功移除重复表达式。登记公开行为、编译和原回归通过。独立组件复验也确认这三项通过，隐藏行为、格式和严格质量仍失败，工具描述仍缺失。 [预算修复回执](evidence/budget/deepseek-search/receipt.json) · [独立组件复验](evidence/flash-components.json)

本轮所有官方请求合计实报 **40,214 token**，另有 GLM 首次流错误的 **9,100 token 本地未计量预留**。最终构建通过 234 项 Rust 测试、格式、严格 Clippy、离线评估 20/20、写后恢复 4/4 以及签名 Messages 恢复。 [离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json)

## 后续验证依据

Flash 已证明在相同总预算下可将编译诊断变成有效写入。下一轮需要同时引入剩余任务约束与当前失败位置，完成工具说明、Rustfmt、Clippy 和隐藏行为。GLM 的后续写入使用了当前文件哈希，却替换了与诊断无关的旧文本。先验证补丁替换范围与实际送模的连续源码一致，再为同文件补齐定义准备足够源码。GPT 的机器审查重复读取当前已通过验收的补丁和项目说明，仍需对读取覆盖度与完成判定做同条件对照。三款候选的冷启动胜出目标继续沿用原题与原独立验收。 [Antigravity 复盘](../JG-0073-blind-self-development/evidence/discussion-antigravity.md) · [ZCode 复盘](../JG-0073-blind-self-development/evidence/discussion-zcode.md) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

[JG-0142](../JG-0142-verify-visible-edits/README.md) 记录了定向补丁写入前的源码校验，以及 Flash 和 GLM 在真实搜索检查点上的后续结果。
