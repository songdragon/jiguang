# JG-0113 在同一构建上重测冻结的两道题

[任务索引](../README.md) · [桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

现有 GPT 和 Flash 通过记录来自不同构建上的检查点续作。需要同一构建、同一干净起点、同一题面和统一独立评分，才能与已冻结的桌面候选比较。复跑包含 GPT-6.2 Sol、DeepSeek Flash 和 GLM-5.4。

- [x] 锁定六个干净工作区、同一构建、固定题面、登记验收和模型参数；核对冻结桌面哈希。
- [x] 三个候选在相同任务 token 上限、权限和交付复核要求下跑完两题。
- [x] 保存六份最终补丁、独立结果与实际用量，基于相同起点对照旧结果。

## 准备结果

六个工作区从冻结的同一 Git 树检出，启动前均干净。登记验收与实际题面分别保存校验和，桌面四份补丁和输出按原清单核验。三个候选分别使用 `openai-responses-v9`、`deepseek-flash-messages-v19` 和 GLM-5.4 的 Messages 基线配置。统一开启交付复核，权限使用已登记检查和同范围的单文件格式化。每例任务上限为 20,000 token。[锁定清单](evidence/manifest.json)

## 官方结果

六例均在首次写入前结束，最终补丁为空，未满足独立评分的交付范围。合计收到 **65,876** 实际 token 回执。GLM 分页末次请求缺回执，吉光另外以 **13,265** token 的预留量记账，无法从本地确认其实际收费。以下每个用量链接对应当次执行日志，补丁和独立结果保存在同目录。[矩阵与逐请求回执](evidence/matrix.json)

| 候选 | 事件分页 | 长行搜索 | 独立通过 |
| --- | --- | --- | ---: |
| GPT-6.2 Sol | [6,472 token](evidence/openai-events/run.log)，两次后预留受限 | [6,400 token](evidence/openai-search/run.log)，两次后预留受限 | 0/2 |
| DeepSeek Flash | [18,205 token](evidence/deepseek-events/run.log)，五次后任务预算不足 | [17,811 token](evidence/deepseek-search/run.log)，四次后任务预算不足 | 0/2 |
| GLM-5.4 | [6,734 实测 token](evidence/glm-events/run.log)，返回无法重放的推理块 | [10,254 token](evidence/glm-search/run.log)，三次后预留受限 | 0/2 |
| Antigravity | 已冻结通过 | 已冻结通过 | 2/2 |
| ZCode | 已冻结通过 | 已冻结未通过 | 1/2 |

桌面仍沿用原始运行的权限与设置，其完整模型用量不可见。上表比较同一题面和评分的交付结果。检查点续作中，Flash 分页和 GPT 搜索各有全通过的历史证据，干净起点的结果展示了此前续作没有覆盖的首次写入问题。[冻结桌面成绩及原始资料](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 失败证据

- GPT 前两次实际输入各为约 3,100–3,200 token，而第二次 14 KB 请求的输入预留约为 14,300。两例仍有逾 13,500 的累计余额时，第三次请求已经无法准入，现有校准需要的第三份回执一直无法取得。
- Flash 分页在同一工作树三次运行相同的公开行为检查，且首次编辑以前的输入已实际消耗 17,507 token。搜索的首次编辑以前实际消耗 17,209 输入 token，四次请求均主要用于搜索和读取。
- GLM 搜索三份真实输入在 3,194–3,517 之间，下一请求仍预留 12,580。分页的返回则触发了 Messages 配置的推理重放保护。两条路径需要分别处理。
