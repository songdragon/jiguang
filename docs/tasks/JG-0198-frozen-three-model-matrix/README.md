# JG-0198 三模型同构建冷启动复验

[任务索引](../README.md)

## 背景与原因

GPT 分页已在保留状态上完成终审，Flash 搜索已能执行受限原生编辑。续作分别验证了恢复
和工具调用，完整表现还取决于冷启动时的上下文探索、各项改动与回归交付，以及最终核验。
用同一构建、原题面与同一套登记及独立检查复验三组候选。
[上一轮续作与终审](../JG-0197-observed-closeout-and-native-repair/README.md) ·
[原三模型矩阵](../JG-0192-retain-evidence-through-budget-transitions/README.md#实测结果)

## 目标与验收

- [x] 同一份冻结构建，用 GPT-6.2 Sol、DeepSeek Flash、GLM-5.4 各冷启动搜索和分页一题。
- [x] 归档实际输入、用量、完整性、独立检查和终态。保留未通过的原始原因。
- [x] 对通过独立检查的真实补丁做可适用的原故障注入，逐项比较桌面基线。

## 过程与取舍

复用 [原运行器](../JG-0192-retain-evidence-through-budget-transitions/evidence/run_matrix.py)，
各候选各题保留原来的 26,000 任务 token、32 次请求与 46 次工具上限。
桌面输入、回复和补丁来自[冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)。

搜索回归的夹具提示采用同一份输出契约，保留摘要与匹配结果行的区别，并指出预览可以保留
匹配前的原文。局部回归修复报告同时要求处理该测试的已见断言和 lint。任务明确要求更新
一项工具说明时，执行提示将该声明列为需要在创建回归前安排的生产改动，沿用工具权限及
源码版本校验。

## 验证与结果

冻结构建来自 `ac923b4`。六次运行实报合计 106,910 token。每题只有一次模型运行，
评分、重放和故障注入均在本地执行。 [构建清单](evidence/candidate/manifest.json)
· [逐题评分与用量](evidence/candidate/matrix.json)

| 模型 | 长行搜索 | 事件分页 | 实报 token |
| --- | --- | --- | ---: |
| GPT-6.2 Sol | 独立 6/6，检出 3/3 个注入故障，终态 `NeedsInput` | 独立 6/6，检出 2/2 个注入故障，终态 `BudgetExhausted` | 43,169 |
| DeepSeek Flash | 缺范围内交付，未进入六项评分，终态 `BudgetExhausted` | 请求确认，未写入，未进入六项评分，终态 `NeedsInput` | 30,957 |
| GLM-5.4 | 缺范围内交付，未进入六项评分，终态 `BudgetExhausted` | 独立 2/6，终态 `BudgetExhausted` | 32,784 |

GPT 搜索在事件 7 记录了修改前的搜索断言失败，在事件 34 首次写入。最终五个已登记
检查通过后，终审却要求证明已复现。按事件 95 的工作树、9,674 token 余额和同一
请求数上限离线恢复，得到与实跑一致的 6,504 请求字节，压缩后的收尾请求缺少
修改前失败证据。常规终审带 `failed_checks_before_first_recorded_edit`，按最后
一次修改收尾的请求省略了它。观察和回放支持将这项证据纳入收尾请求并显式标记为
修改前的检查。 [搜索运行账本](evidence/candidate/openai-search/events.jsonl)
· [收尾重放](evidence/search-closeout-replay.json)

GPT 分页工作树通过独立检查，仍需发送一次终审请求。预检余额为 1,135 token，
估算需 9,947 输入与至少 128 输出。搜索和分页回归分别检出短行空格、首次匹配、
长字面量上限，以及首个 Run 限制和未知 Run 回退。
[搜索注入](evidence/openai-search-mutation.json) · [首个 Run 注入](evidence/openai-first-run.json)
· [未知 Run 注入](evidence/openai-unknown-run.json)

Flash 搜索有一次修复请求耗尽 6,000 输出 token。随后实现了生产改动，回归还缺
可接受的修复。余额 2,500 token，下一轮定向请求估算需 4,205 输入与至少 2,048 输出。
Flash 分页已经在请求里得到当前版本源码，仍要求用户确认内部方法签名。
GLM 搜索在下一轮只差 64 token 时结束。GLM 分页在预估 10,960 输入超过 8,874
余额时结束，新增回归存在 `Value` 与 `&Value` 比较的编译错误。
[Flash 搜索](evidence/candidate/deepseek-search/status.json)
· [Flash 分页](evidence/candidate/deepseek-events/status.json)
· [GLM 搜索](evidence/candidate/glm-search/status.json)
· [GLM 分页](evidence/candidate/glm-events/status.json)

桌面基准复用冻结的输入、答复和补丁。Antigravity 两题独立 6/6，ZCode 分页
6/6、搜索 4/6。Antigravity 搜索检出 3/3 个注入故障，两份桌面分页补丁均检出
2/2。对 Antigravity 补丁注入时只替换生产 SQL，保留测试 SQL。GPT 两题独立检查
与最佳桌面补丁持平，仍有真实终态差距。
Flash 和 GLM 尚未在这组冷启动测试中达到两题完整交付。
[原桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)
· [桌面搜索故障注入](../JG-0187-search-mutation-matrix/evidence/archived-matrix.json)
· [桌面分页故障注入](evidence/peer-paging-mutations.json)

对同一构建运行格式检查、严格 Clippy 与锁定依赖的全工作区测试，289 项通过。
Fake 验收 20/20、误完成 0 项，四次中断恢复全部通过。
[Fake 验收](evidence/fake.json)
