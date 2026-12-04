# JG-0198 三模型同构建冷启动复验

[任务索引](../README.md)

## 背景与原因

GPT 分页已在保留状态上完成终审，Flash 搜索已能执行受限原生编辑。续作分别验证了恢复
和工具调用，完整表现还取决于冷启动时的上下文探索、各项改动与回归交付，以及最终核验。
用同一构建、原题面与同一套登记及独立检查复验三组候选。
[上一轮续作与终审](../JG-0197-observed-closeout-and-native-repair/README.md) ·
[原三模型矩阵](../JG-0192-retain-evidence-through-budget-transitions/README.md#实测结果)

## 目标与验收

- [ ] 同一份冻结构建，用 GPT-6.2 Sol、DeepSeek Flash、GLM-5.4 各冷启动搜索和分页一题。
- [ ] 归档实际输入、用量、完整性、独立检查和终态。保留未通过的原始原因。
- [ ] 对通过独立检查的真实补丁做可适用的原故障注入，逐项比较桌面基线。

## 过程与取舍

复用 [原运行器](../JG-0192-retain-evidence-through-budget-transitions/evidence/run_matrix.py)，
各候选各题保留原来的 26,000 任务 token、32 次请求与 46 次工具上限。
桌面输入、回复和补丁来自[冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)。

搜索回归的夹具提示采用同一份输出契约，保留摘要与匹配结果行的区别，并指出预览可以保留
匹配前的原文。局部回归修复报告同时要求处理该测试的已见断言和 lint。任务明确要求更新
一项工具说明时，执行提示将该声明列为需要在创建回归前安排的生产改动，沿用工具权限及
源码版本校验。

## 验证与结果
