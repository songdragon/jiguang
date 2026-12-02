# JG-0044 跨 Run 保留编辑前的验证失败

[任务索引](../README.md) · [长程任务](../JG-0040-long-self-development-evaluation/README.md)

## 背景与原因

JG-0041 的一条 GPT 任务在序号 11 成功复现缺少命令选项的错误，首写在序号 42。
终局的三项验收与当前工作区匹配，模型却在无工具收尾请求后要求用户提供首写前结果。
当前 `observed_checks` 只表示每项检查的最近一次结果，后来的通过会覆盖原先的失败视图。
[原事件与终局回执](evidence/reproduced-gap.json)

## 目标与验收

- [x] 从真实账本重建出错的收尾请求，并校验编码体积。验证新视图可以同时表示
  编辑前失败和终局检查通过。
- [x] 从可信检查结果构建编辑前证据。核对任务版本、验收 ID 和原命令，
  要求校验前后指纹一致。遇到文件改动或不确定的命令效果即结束历史范围。
- [x] 对实际失败的收尾请求重复比较有无该证据时的模型终局。
- [x] 在两款模型同题及恢复场景中复验。评估无人交付、验收正确性和成本。

## 隔离设计

Responses V2 和 Flash Messages V7 的模型请求为现有验收列表附加第一份符合条件的编辑前失败，
只携带退出码和对应工作区指纹。通过结果仍用于当前快照验收，历史失败用于说明复现已经执行。
普通和无工具收尾请求共用这份验收视图。

冻结的 Responses 收尾请求重建为 6,676 字节，与事件记录一致。增加行为失败证据后为
6,828 字节。该重建对照用于核对请求字段的变化。
[重建回执](evidence/closeout-reconstruction.json) · [重建脚本](evidence/prove_closeout.py)

## 结果与采用决定

| 对照 | 原收尾视图 | 保留编辑前失败 |
| --- | ---: | ---: |
| GPT‑6.2 Sol / 原 Responses 请求重放 | 0/3 完成 | 3/3 完成 |
| DeepSeek Flash / 同一事实构造的 Messages 请求 | 3/3 完成 | 3/3 完成 |

GPT 原视图三次都指出缺少编辑前证据，增加字段后均报告完成。Flash 两组都完成。
Messages 对照用相同任务与最终状态构造，属于收尾阶段测试。
两条完整长程同题使用带证据构建，GPT 独立交付通过，耗用 368,970 tokens；
Flash 仅通过行为检查，耗尽预算，耗用 663,113 tokens。
[Responses 重放](evidence/responses-probe.json) · [Messages 同状态对照](evidence/messages-probe.json) ·
[官方同题回执](evidence/live-pair.json) · [重放脚本](evidence/probe_closeout.py)

合入编辑前证据保留。该改动修复了已复现的状态缺失，模型对单个失败退出码仍需结合诊断判断失败原因。
与当前快照关联的通过证据、工具权限及完成门槛按原规则验证。97 项 workspace 测试、
严格 Clippy、20 项 Fake 用例及其中 4 项写后等故障恢复通过。思考 Messages 和签名前缀夹具通过。
Flash 的长程任务仍需要推进到兼容性和工程检查齐备。
[离线验收](evidence/offline-receipt.json)

## 官方模型恢复复验

已提交的 `981455c` 构建对 GPT‑6.2 Sol 和 DeepSeek Flash 各跑一次官方故障恢复。
可复现夹具先在未改源码上执行并记录行为失败，两款模型各写一次修复并触发写后入账故障。
两次都用原 Task 和原模型恢复，序号 23 对账原写入，序号 24 才发出首个恢复请求。
最终通过外部行为验收，写入及对账各一次，两个最终指纹一致。
[GPT 回执](evidence/recovery-openai.json) · [Flash 回执](evidence/recovery-deepseek.json)
