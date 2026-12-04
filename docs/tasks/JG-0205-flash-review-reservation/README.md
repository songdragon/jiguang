# JG-0205 校准 Flash 完整改动终审的输入预留

[任务索引](../README.md) · [上游真实结果](../JG-0204-closeout-diagnostic-evidence/README.md#flash-在原余额内通过全部独立验收)

## 背景与原因

Flash 的分页补丁通过 6/6 独立验收和 2/2 故障注入。五项登记验收也在同一快照
通过。原任务剩 4,237 token，吉光估算终审需要 11,162 输入和至少 128 输出，
在请求发出前停止。

## 目标与验收

- [x] 从该快照复现准入失败，分别量出含上下文 diff 和完整增删行的本地 tokenizer 结果。
- [x] 当通用估算无法通过时，为官方 Flash 的只读完整增删行终审提供单独预留。
  核对全部改动、原任务、项目规则、基线失败和当前通过回执仍在请求中。
- [x] 在同一快照用原余额与共同的较高余额对照旧版和新版。原余额继续按原结果结束。
- [ ] 从冷启动保留足够的终审额度，取得真实 Flash 终审和可比较的完整交付。

## 过程与取舍

固定 DeepSeek 官方 tokenizer 文件，校验 SHA-256
`c90dfa01249db1be4245780a052ede752e1361c612ac6d08e2bdada7d599476b`。
对两种实际协议 JSON 和解码后的可见文本做离线计数，完整增删行请求分别为
6,620 和 5,790 token。服务端仍会加消息模板，实际消耗以供应商用量为准。
[官方 tokenizer](https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash/blob/main/tokenizer.json)
· [DeepSeek 用量说明](https://api-docs.deepseek.com/quick_start/token_usage/)
· [离线计数](evidence/offline-tokenizer.json)

新估算只在 Flash V19 现有完整增删行终审模式使用，并由官方 Messages 连接
启用。ASCII 按每字节 0.35 token，其他字节保留原 0.5 的比例，另留 128
token 固定余量。预算充足时使用原标准估算。原工具权限、最低输出额度和
快照检查继续执行。该计数在平台适配层完成，运行时未引入 tokenizer 依赖。

## 验证与结果

同一真实补丁和快照，旧构建 `503f333` 在 8,400 token 的离线条件下仍然拒绝
终审。候选预留 8,120 输入与 279 输出，发出只读请求给本地夹具。两份请求的
375 条增删行逐项一致。候选保留原任务、项目规则、改前失败和五项登记回执。
在原有 4,237 token 的余额下，两者都拒绝发请求。对照运行没有调用 DeepSeek。
[同快照对照](evidence/replay-comparison.json)
· [候选请求](evidence/candidate-wire.json)

以真实记录复算，冷启动至首次回归报错已结算 15,479 token。两次有效的
定向修复合计 4,585 token。即使从候选预算链排除一次无变化的旧实验，
26,000 的原上限仍只留 5,936 token，距离新终审最低预留 8,248 还差
2,312。后续复验需要从实现和回归生成阶段节省这部分额度。

格式、严格 Clippy、305 项 Rust 测试通过。Fake 20/20，写后恢复 4/4，
误报完成 0。 [离线结果](evidence/fake.json)
