# JG-0156 给 Flash 定向修复保留编辑输出

[任务索引](../README.md) · [搜索题检查点](../JG-0153-repair-reservation-and-regression-contract/README.md#搜索检查点续作) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景

DeepSeek 官方公布 `deepseek-flash` 支持 1,048,576 token 上下文。搜索题复现的是吉光的本地运行额度。在剩余 6,406 token 的运行中，吉光为该次修复预留 5,299 输入 token，留给编辑的输出额度为 1,107。供应商实报输入为 2,799，模型提交的编辑参数未通过校验。记录只保留了旧校验错误，无法还原原始替换条目数。 [DeepSeek 模型元数据](https://api-docs.deepseek.com/api/list-models/) · [真实回执](../JG-0154-review-finding-continuation/evidence/support-official/flash/receipt.json)

## 目标与验收

- [x] 在同任务、同版本、同模型绑定且相近请求大小时，复用已计量源码请求的保守估算，为定向修复保留更大的输出额度。
- [x] 让工具定义和本地校验使用同一套替换数量约束，并分别报告空数组和超量。
- [x] 固定 6,406 token 余额，只重放该失败检查点，比较预留、实报、实际工作区编辑和登记验收。

## 同检查点复验

定向修复优先使用同类编辑的实报样本。样本不足时，才使用同任务三份可比较的源码读取和分析请求做保守估算。新增非 ASCII 字节及其集中程度增加预留。两份样本或载荷超出比较范围时，保留适配器的估算。空替换数组和超量替换各有独立错误，工具声明使用相同限制。

| 单次修复 | 预留输入 | 可用输出 | 实报输入 | 实报输出 | 结果 |
| --- | ---: | ---: | ---: | ---: | --- |
| 归档旧构建 | 5,299 | 1,107 | 2,799 | 99 | 编辑参数校验失败，未写入 |
| 新构建 | 3,728 | 2,678 | 2,867 | 2,052 | 写入搜索回归，自动复验 |

新构建实报 4,919 token。回归触发真实 Cargo 编译，报 `excerpt_without_marker` 缺少闭合括号。单次复验固定一轮模型请求，到达请求次数上限时仍有 1,487 token，终局是 `BudgetExhausted`。独立评分仍未通过，最终补丁缺少工具描述，因此评分在文件范围门槛停止。编译结果取自吉光的实际登记验收。后续可以从这次写入后的事件和补丁恢复。 [前后回执](evidence/receipt.json) · [续作事件](evidence/events.jsonl) · [候选补丁](evidence/candidate.diff) · [独立评分](evidence/grade.json) · [检查点复现](evidence/checkpoint.py)

复现脚本默认重建修复前状态，传入 `--after-repair` 可加载修复后的候选和事件。已离线重建写后账本并用 CLI 读取登记验收和终局。格式、严格 Clippy、248 项 Rust 测试、20 道离线任务和全部恢复场景通过。

后续使用编译器给出的开括号位置完成实际修复。新诊断与候选已归档。 [写后续作](../JG-0157-compiler-opening-anchor/README.md)
