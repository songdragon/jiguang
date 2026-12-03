# JG-0139 保留可执行回归契约并推进 CLI 接线写入

[任务索引](../README.md) · [上轮实测](../JG-0138-retained-delivery-evidence/README.md)

## 背景与验收

Flash 在低预算下写出了回归文件，Rust 编译器报告字符串未闭合。生成的文件还把 Fake 脚本当作 Python 进程，缺少实际 CLI 调用和事件断言。GPT 已经读到缺失字段诊断、分发和被调函数源码，仍停留在读取阶段。

- [x] 从实际观察的同目录测试中识别 Fake JSON、CLI 入口和参数契约，在紧预算下保留完整调用信息。
- [x] 当短小的已登记 Rust 回归出现词法错误时，从文件起点读取。完整观察到 EOF 时，允许一次带版本的全文修复并执行登记测试。
- [x] GPT 当前的缺失字段诊断同时有声明、分发和唯一被调签名时，聚焦最小接线编辑。证据不足时保留读取。
- [x] 用冻结检查点回放工具与验收链，再用指定模型验证自主结果。

## 设计

对可确认使用吉光 Fake CLI 的测试，按实际观察的同目录测试源码识别 JSON 写入、`--fake-script` 和真实 CLI 入口。低预算创建时保留结构化调用契约，避免从两段截断代码拼装测试。修复损坏的回归测试时沿用同一契约，继续要求断言真实 CLI 的结果。

词法错误导致局部 Rust 片段含义不明确。短测试先从第 1 行读取，只有完整编号范围和 EOF 得到观察才允许一次全范围替换，其他情况继续使用逐处版本编辑。

CLI 接线只有在真实编译诊断、子命令声明、实际分发和唯一被调签名共同可见时进入编辑阶段。模型可提交编辑或明确请求输入。执行器使用给定版本和精确源码写入，重新执行登记行为检查。

## 回放验证

GPT 检查点回放执行了两处版本编辑及登记行为、质量检查。Flash 检查点回放执行了带版本的范围替换，新测试实际启动吉光 CLI，并从持久化事件中验证 `search` 输出。登记回归、行为和编译通过，格式和质量仍失败。两份原始检查点均通过字节一致性核对。 [回放脚本](evidence/replay.py) · [回放结果](evidence/replay.json)

最终构建通过格式、严格 Clippy 和 230 项 Rust 测试。首次测试有一项静默子进程清理测试失败，完整重跑通过。离线评估通过 20/20，包含四个写后中断恢复案例，签名 Messages 恢复也通过离线回放。 [离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json)

## 官方续作

三个官方端点使用相同的最终构建，分别从已有的真实检查点续作。原独立验收为 **0/3**，本轮供应商实报合计 **27,569 token**。桌面端完整同题输入、输出和评分均已有归档，本轮沿用 Antigravity 2/2、ZCode 1/2 的冻结成绩。 [构建与检查点清单](evidence/official-plan.json) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

| 模型 | 本地整次上限 | 实报 token | 实际结果 |
| --- | ---: | ---: | --- |
| GPT-6.2 Sol | 17,000 | 13,183 | 首次请求提交两处接线编辑，登记行为与质量通过。随后写入分页回归，回归失败，修复前耗尽本地预算。最终补丁通过独立公开行为、隐藏行为和编译，格式、质量、回归未通过。 |
| DeepSeek Flash | 13,000 | 8,653 | 首次请求修好登记回归，回归、公开行为和编译通过。格式与质量失败后，下一次请求提出 `git diff`，停在精确命令的授权边界。最终补丁缺少要求的工具描述改动，整体评分停在范围检查。单独运行同一验收组件，回归通过，隐藏行为仍失败。 |
| GLM-5.4 | 9,000 | 5,733 | 两次请求完成一次只读检索、一次行为检查及源码读取，工作区无写入。还剩 3,267 token，下一次输入预估 3,552 token，请求在本地被拦下。 |

[GPT 回执](evidence/official/openai-events/receipt.json) · [GPT 独立评分](evidence/official/openai-events/grade.json) · [Flash 回执](evidence/official/deepseek-search/receipt.json) · [Flash 独立评分](evidence/official/deepseek-search/grade.json) · [Flash 组件验证](evidence/flash-component-checks.json) · [GLM 回执](evidence/official/glm-search/receipt.json) · [GLM 独立评分](evidence/official/glm-search/grade.json)

## 续作依据

Flash 修复回归的请求是 9,487 字节，实报输入 2,631 token。格式、质量失败后的请求增至 19,561 字节，实报输入 5,386 token。后续可从这次检查点对比按失败验收投影的短请求，保留当前文件版本、未完成交付和可直接操作的诊断，并验证签名 Messages 恢复。精确 `git diff` 停止应单独记账。 [本地预算和模型窗口的实测](../JG-0135-scoped-paths-and-bindings/README.md)

GPT 进入回归修复后有一次付费请求被运行时拒绝。应核对修复提示、展示的工具和允许的模型响应是否一致，再测这次失败后留存的 3,817 token 能否支持一次有效编辑。GLM 的下一次请求预算只差数百 token，应先验证缩短重复行为检查与未找到文件的历史能否送出首个写入请求。三个模型仍需在相同冷启动条件下完成两题，才能对照桌面成绩。

[JG-0140](../JG-0140-verification-context/README.md) 记录了保留当前验收证据后的结果。GPT 修复分页回归，单文件格式收尾后独立评分通过。Flash 和 GLM 均已发出含当前诊断的请求，仍待产生新的有效写入。
