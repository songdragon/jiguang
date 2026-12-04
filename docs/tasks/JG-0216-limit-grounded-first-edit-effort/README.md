# JG-0216 已读目标源码时调整 Flash 首写推理强度

[任务索引](../README.md) · [精确源码准备及实跑](../JG-0214-ground-requested-tool-source/README.md)
· [桌面复盘](../JG-0073-blind-self-development/evidence/discussion-zcode.md)

## 背景与原因

长行搜索上一轮首请求已经包含带版本的实现、调用点及辅助函数。Flash 连续两轮各用尽
6,000 输出 token，实际花费 18,661 token，未执行写入；随后本地累计预算拦住下一轮。
仅调整输入长度无法解决已观察到的输出截断。

## 目标与验收

- [x] 仅在 Flash V19 首写显示行为诊断定位的实现源码范围时发送直接的单动作提示。
- [x] 验证官方 Messages 在 6,000 以内启用低推理强度，并保留缺失范围的精准补读工具。
- [x] 使用同题和原 26,000 token 上限复验，记录首写、用量、终局和独立验收。

## 过程与取舍

使用已有的行为诊断局部修复入口。该入口核对实际 `source_view` 覆盖定位到的实现范围，
然后才组装可编辑请求。此时给 Flash 一条精简的首写指令，保留版本前置条件、补读、工具
范围和写后验收。官方适配器将小输出额度的首写请求映射到 `output_config.effort = low`，
推理保持启用。
[DeepSeek 推理强度协议](https://api-docs.deepseek.com/guides/thinking_mode/)

## 验证与结果

复用原长行搜索账本的首写前检查点。Flash 请求从 12,231 减至 11,947 字节，仍可读取或
编辑，保留实现与辅助函数。正式请求的推理强度为 `low`。较晚的 Flash 通用诊断请求和
GLM 首请求的对照字段一致。回放未调用供应商。[请求编码对照](evidence/wire.json)

冻结构建 `e98fde9` 复用相同题面及 26,000 token 额度。首轮仍耗尽 6,000 输出 token。
第二轮写入生产实现，随即通过登记的行为、编译、格式与质量检查。第三轮写入注册回归；该
测试把文件路径传给 `--accept`，而实际 CLI 只接受内联 JSON。质量检查同时发现未使用的
断言辅助函数和多余生命周期。模型实报合计 20,481 token，剩 5,519，下一轮估计需要
6,641 输入加 16 输出 token。最终 `BudgetExhausted`，且工具说明缺失，未满足独立改动范围门槛。
[运行账本](evidence/live/events.jsonl) · [回归诊断](evidence/live/regression-diagnostic.txt)
· [质量诊断](evidence/live/quality-diagnostic.txt) · [独立评分](evidence/live/grade.json)

这次达到两次旧请求均未达到的首次写入，并生成了注册回归文件。单次对照无法把改善归因
到提示词或推理档位中的某一项。下一步沿用缓存在本地的桌面基准，复用其真实运行和测试
样例约束回归生成，并把已失败断言、CLI 参数与局部测试合并进可准入的修复请求。

格式、严格 Clippy、315 项 Rust 测试、Fake 20/20、写后恢复 4/4 与签名 Messages
夹具通过。全量测试首次运行有一项与本次改动无关的 Git 子进程用例读到了空 PID 文件，
重跑通过。[离线评估](evidence/offline.json) · [恢复夹具](evidence/recovery.json)
· [归档校验和](evidence/sha256.json)
