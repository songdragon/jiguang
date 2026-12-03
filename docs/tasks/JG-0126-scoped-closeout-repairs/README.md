# JG-0126 限定复核工具并修复 Flash 注册验收参数

[任务索引](../README.md) · [触发问题的两份账本](../JG-0125-contract-review-budget/README.md#官方续作)

## 背景与目标

GPT 已通过实际回归，但在看到工具说明文件后调用了三个其他路径的读取工具，耗尽复核预算。Flash 的两个测试都进入了执行，因共用启动函数缺必填验收参数而失败。原诊断提取只保留显式标注 stderr 或结构化报告，遗漏了等式断言消息里内联打印的 CLI Usage。

## 验收

- [x] 本地回放 GPT 的真实检查点。低预算复核只允许对所示文件做一次编辑或一个有界读取，工具 schema 和执行前验证共同限制路径。
- [x] 本地回放 Flash 的真实检查点。从同一断言位置提取明确的 CLI 缺参数诊断，将共享启动函数限定为带版本号的编号编辑，保留真实验收范例及测试原断言。
- [x] 用同一二进制完成两款官方续作，保存独立评分与账本。
- [ ] 用干净树验证两个模型在两道固定题的交付结果。

回放保留两份原补丁。GPT 请求 8,424 字节，两个文件工具的路径均限定到工具说明。Flash 请求 8,807 字节，只提供 `edit_lines`，范围覆盖失败的共享启动函数。按官方 Flash 适配器估算为 4,532 输入 token，加上最低 768 输出可在原剩余 6,088 token 内发出。[回放数据](evidence/replay.json) · [回放脚本](evidence/replay.py)

## 官方续作

两例使用同一构建，各追加 11,000 累计 token 上限。沿用原题、原验收与独立评分。

| 模型 | 本轮实报 token | 吉光终局 | 独立评分 |
| --- | ---: | --- | --- |
| GPT-6.2 Sol | 3,906 | Completed | 通过全部检查 |
| DeepSeek Flash | 7,157 | BudgetExhausted | 未通过 |

GPT 第一次请求直接修订工具说明。循环自动复验五项登记检查，第二次请求结案。独立评分验证了文件范围、无新增 Lint 豁免、公开与保留行为、编译、格式、严格质量，以及真实执行的回归。候选补丁经复验保持一致。长行搜索该续作链累计实报 **66,103 token**。[独立评分](evidence/openai/grade.json) · [用量](evidence/openai/receipt.json) · [账本](evidence/openai/ledger-summary.json) · [原始补丁](evidence/openai/candidate.diff)

Flash 第一次请求让测试调用带上验收配置，但引用了兄弟测试文件里的两个辅助函数。第二次请求补上验收配置构造，当前编译仍因 `verify` 函数在本文件缺失而失败。两个回归尚未跑通，工具说明仍缺。此续作链累计实报 **55,669 token**，计入此前旁支后同题累计 **72,285 token**。[独立评分](evidence/deepseek/grade.json) · [用量](evidence/deepseek/receipt.json) · [编译诊断](evidence/deepseek/regression-diagnostic.txt) · [账本](evidence/deepseek/ledger-summary.json)

已通过 215 项 Rust 测试、格式、严格 Clippy、20/20 离线任务、4/4 写后恢复和签名 Messages 回放。GPT 的成功属于长行搜索检查点续作，完整冷启动矩阵仍待验证。[离线任务](evidence/offline.json) · [签名恢复](evidence/recovery.json) · [Flash 后续任务](../JG-0127-regression-fixture-dependencies/README.md)
