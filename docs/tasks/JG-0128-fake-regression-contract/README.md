# JG-0128 用仓库的真实工具定义修复 Fake 回归

[任务索引](../README.md) · [触发问题的账本](../JG-0127-regression-fixture-dependencies/README.md#实现与结果)

## 背景与实现

两个新增回归编译通过后在同一个启动位置报告 Fake 脚本的 `ScriptEntry` 解析失败。局部修复原先只能看到启动处和同目录测试，缺少脚本动作及其工具参数。

从注册回归保留解析诊断。需要时读取当前测试中生成的动作和题目所列的单一未修改 Rust 源文件。只有找到了与实际动作同名的工具声明，才用该声明、当前版本源码和同目录事件处理示例组成修复请求。保留精确旧文本校验和原注册验收。

## 验证

- [x] 用真实检查点回放。请求显示错误的 `pattern`、实际接受的 `query` 与 `path`，以及真实事件中的 `result` 字段。大小从 14,297 缩至 8,960 字节，官方适配器估算输入 4,608，与最低 768 输出之和低于当时剩余的 5,569。
- [x] 使用同一候选构建续跑 Flash，追加上限 12,000 token，实报 7,588。模型发现了 `query`，实际编辑仍失败，原始旧片段在两处测试中重复出现。独立评分未通过。
- [ ] 新增回归及完整独立评分均通过。

本续作链累计实报 68,688 token，计入此前旁支后的同题总量为 85,304。两次本轮续作合计实报 13,019 token。格式、严格 Clippy、217 项 Rust 测试、离线任务 20/20、4/4 恢复和签名 Messages 回放通过。[精确回放](evidence/replay.json) · [真实请求与编辑](evidence/deepseek/ledger-summary.json) · [独立评分](evidence/deepseek/receipt.json) · [离线任务](evidence/offline.json) · [恢复回放](evidence/recovery.json)

下一项见 [JG-0129](../JG-0129-repeated-fixture-action-anchors/README.md)。
