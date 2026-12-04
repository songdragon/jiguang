# JG-0212 按输出额度设置 Flash 只读终审推理强度

[任务索引](../README.md) · [输入预留与实跑](../JG-0211-calibrate-decoded-review-input/README.md)

## 背景与原因

在保持审查内容的条件下，Flash 的两次完整变更终审分别耗尽 1,529 和 2,593 个
输出 token。DeepSeek Messages 可以用 `output_config.effort` 控制推理强度，
默认使用 `high`。[推理模式](https://api-docs.deepseek.com/guides/thinking_mode/)
· [Messages 兼容文档](https://api-docs.deepseek.com/guides/anthropic_api/)

## 目标与验收

- [x] 在官方 Flash 的完整变更只读终审中，输出上限不超过 3,072 token 时启用
  `low` 推理强度。保留推理、全部审查证据、验证门槛和原任务额度。
- [x] 从同一已验收快照，在原终审前的余额内做一次官方复验。

## 过程与取舍

核心显式标记完整变更证据。Messages 适配器据此设置推理强度。其他请求、端点、
工具能力和协议保持原配置。3,072 是覆盖两次实测截断的一档局部阈值。

## 验证与结果

离线回放比对了实际发送形态。推理继续启用，`output_config.effort` 为 `low`。
忽略隔离目录后，任务、所有增删行、验收和系统指令逐项一致。
[请求回放](evidence/replay.json)

官方复验预留 6,584 输入、2,593 输出，实耗 5,360 输入和 2,593 输出，共
7,953 token。与默认强度对照一样，终审达到输出上限，终态仍是
`BudgetExhausted`。无工具调用和工作区变更，五项登记凭证仍对应最终快照。
此样本表明调低推理强度本身仍不足以交付判定。
[真实回执](evidence/live/result.json) · [事件账本](evidence/live/deepseek-events/events.jsonl)
· [归档校验和](evidence/live-sha256.json)

格式、严格 Clippy、312 项 Rust 测试通过。Fake 20/20，写后恢复 4/4，误报完成 0。
[离线评估](evidence/fake.json)
