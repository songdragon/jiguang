# JG-0213 当前构建的三模型两题冷启动对照

[任务索引](../README.md) · [上轮三模型对照](../JG-0198-frozen-three-model-matrix/README.md)
· [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与原因

此前的定向修复验证了真实编辑、单次最终验收及完整终审请求。整题表现还取决于
首次定位、实现与回归、预算分配和任务结案。对当前同一构建重新跑固定的两道题，
以独立评分比较 GPT-6.2 Sol、DeepSeek Flash、GLM-5.4 和冻结的桌面结果。

## 目标与验收

- [x] 使用同一个构建从干净题面运行六组组合，保持题目、权限和固定预算。
- [x] 保存实际输入、运行账本、终态、独立评分和可适用的故障注入结果。
- [x] 比较上轮冷启动与桌面基准，定位各模型还需改进的阶段。

## 过程与取舍

冻结构建 `81c567c`。单题沿用 26,000 任务 token、32 次请求、46 次工具、
450 秒和原登记检查。复用 [运行器](../JG-0192-retain-evidence-through-budget-transitions/evidence/run_matrix.py)
及已保存的 Antigravity、ZCode 输出。

## 验证与结果

| 模型 | 长行搜索 | 事件分页 | 两题实报 token |
| --- | --- | --- | ---: |
| GPT-6.2 Sol | `Completed`，独立 6/6，故障注入 2/3 | `Completed`，独立 6/6，故障注入 2/2 | 39,628 |
| DeepSeek Flash | `NeedsInput`，首次写入前请求源码 | `BudgetExhausted`，补丁新增 lint 豁免，未进入六项评分 | 35,788 |
| GLM-5.4 | `BudgetExhausted`，首次写入前停在请求准入 | `BudgetExhausted`，缺失登记的回归文件，未进入六项评分 | 32,015 |

六次实报合计 107,431 token。另有一次 GLM 分页请求超时，未收到用量回执，
吉光本地保守结算 16,611 个预留 token。两次 Flash 只读终审的 15,906 实报
token 单列，不计入冷启动。未进入六项评分的样本保留各自的范围或 lint 门槛结果。
[冻结清单](evidence/candidate/manifest.json) · [六组完整回执](evidence/candidate/matrix.json)
· [与旧构建及桌面评分对照](evidence/comparison.json) · [归档校验和](evidence/candidate-sha256.json)

GPT 从上一轮冷启动两题均未结案提升到两题 `Completed`。两题实报
从 43,169 降到 39,628 token。两题独立评分都与 Antigravity 持平，分页的
故障注入也与两份桌面补丁持平。搜索的新增回归漏检“选取最后一次匹配”，
Antigravity 及吉光上一轮的 GPT 补丁都能检出这一反例。ZCode 的搜索独立评分为
4/6，原始回归未通过，因此它的搜索故障注入结果未计分。
[搜索注入](evidence/mutations/openai-search.json)
· [首 Run 注入](evidence/mutations/openai-events-first-run.json)
· [未知 Run 注入](evidence/mutations/openai-events-unknown-run.json)
· [故障注入校验和](evidence/mutation-sha256.json)

### 对照评审建议

Antigravity 原评审提出在写后及时跑新增回归与严格质量检查。现版 GPT 能在
原预算内执行全部登记验收及终审，搜索回归却未构造同一行出现两次匹配的情形。
需要针对次序、边界和互斥选择，在写入回归前核对该测试能否区分两种结果。
Flash 分页生成了 460 多行的回归补丁。第一次失败是测试辅助函数缺少
`Debug` 约束，修正后两条回归仍失败，最终补丁还保留新增的 `allow(dead_code)`。
GLM 分页的生产路径通过登记行为、编译和质量检查，新增回归文件仍未创建。
[Antigravity 原评审](../JG-0073-blind-self-development/evidence/discussion-antigravity.md)
· [Flash 分页账本](evidence/candidate/deepseek-events/events.jsonl)
· [GLM 分页账本](evidence/candidate/glm-events/events.jsonl)

ZCode 原评审要求根据实际送模内容区分重复读取与必要补读。Flash 搜到了渲染调用，
却反复读取帮助函数和其他区间。两个局部回放都保留了预览帮助函数，缺少搜索实现的
定义及渲染调用原文。GLM 最后拿到了唯一的搜索函数定义位置，3,374 token 的
余额不足以提交下一轮请求。额外预算的离线对照也未把当时的定义位置呈现在
选中请求里。两者都需要先把已定位的声明转为带版本的窄范围源码，再让模型进入首写。
[ZCode 原评审](../JG-0073-blind-self-development/evidence/discussion-zcode.md)
· [送模内容回放](evidence/source-replay.json)
