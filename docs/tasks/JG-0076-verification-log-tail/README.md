# JG-0076 优先展示失败检查的末尾诊断

[任务索引](../README.md) · [Flash 官方回执](../JG-0075-early-registered-regression/evidence/live-results.json)

## 背景与目标

最新 Flash 分页样本在首次写入前耗尽。第一次登记检查正确复现问题，stderr 工件
有 6,459 字节。原观察取前 4 KiB，末尾的 `unexpected argument '--run-id' found`
没有进入该条工具结果。随后模型读取这个工件五次。首个读取已包括报错，之后四次仍
继续翻阅。先让第一次回填直接带上具体诊断，再观察模型是否减少额外读取并开始写入。

## 验收与范围

- [x] 登记检查的非零退出，在单条 stdout 或 stderr 已完整捕获且超过 4 KiB 时，
  展示最多 2 KiB 的 UTF-8 对齐尾部并标注省略。短输出沿用完整预览。成功、未知
  或采集阶段已截断的输出沿用原路径。
- [x] 原始工件的内容、哈希和退出码保持，复用现有工件回读和验收证据。
- [x] 用 Flash 样本中的真实 stderr 工件走 Fake 和真实 Verify，核对首次返回可见错误。
- [x] 用同一冻结题及受控预算验证官方模型额外翻日志的次数与首写率。

## 验证

把[原始 stderr 工件](evidence/first-verify.stderr.txt)和[首次工具结果](evidence/first-verify-event.jsonl)
交给 [Fake 回放](evidence/replay.py)。原工具结果的 stderr 预览为 4,116 字节，报错缺失。
候选首次回填为 2,048 字节，保留确切报错。回放还核对落盘原始工件逐字节一致。
[回放证据](evidence/flash-event-preview.json)

全量 Rustfmt、严格 Clippy、125 个锁定 workspace 测试通过。Fake 任务 20/20，
误完成 0，中断恢复 4/4，Messages 签名前缀夹具 8/8 达到预期终局。

官方复测使用日志尾部和工具额度策略的组合候选。Flash 首次工具结果带确切报错，同工件
回读从五次降至一次，并首次写入实现与测试。完整独立验收仍失败。
[组合候选的官方证据](../JG-0077-delivery-tool-budget/README.md)
