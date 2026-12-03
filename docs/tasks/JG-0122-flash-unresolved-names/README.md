# JG-0122 聚合同一文件的未解析名称错误并局部修复

[任务索引](../README.md) · [触发问题的编译证据](../JG-0121-flash-prepared-source-retention/evidence/compile-diagnostic.txt)

## 背景与验收

Flash 长行搜索首写把实现函数加进了 `WorkspaceTools`，调用遗漏 `Self::`，并使用了未声明的常量。受影响位置都在同一已编辑文件的有界区间。原局部编译修复仅接受一处编译错误，模型在后续请求里再次跑了行为检查。

- [x] 对当前快照、同一已改且点名文件内的 E0425 错误合并定位。混合错误、跨文件和过宽范围沿用普通修复。
- [x] 用原失败账本确认定向请求实际含有常量和函数调用位置，回放保持原补丁。
- [x] 用 Flash 真实续跑，复验编译、行为和独立评分，记录累计用量。

聚合后先读取能覆盖首尾错误的连续源码，再由模型按原文做单文件编辑。修改后重跑已登记编译检查。当前工作区的验证结果仍决定是否继续。

## 回放与真实续作

在原失败补丁上离线重放，新构建读取 `tools.rs` 第 395–485 行，第一条待发送请求包含常量和函数调用的诊断，只提供 `edit_file`。请求 11,288 字节。[编译修复回放](evidence/compiler-replay.json)

从 JG-0121 检查点继续用 Flash，采用新构建并单独设置 15,000 token 续作上限。续作消耗 **11,619 token**，原冷启动消耗 27,981，两轮共 **39,600 token**。第一个模型请求后编译和公开行为验收通过。模型随后创建了仅含占位文本的回归文件，测试编译失败，后续修复未完成。[运行与预算](evidence/manifest.json) · [执行日志](evidence/run.log) · [回归失败证据](evidence/regression-diagnostic.txt)

最终补丁仍通过独立公开及保留行为用例。新增回归占位文件使全目标编译、格式、严格质量和独立回归失败，工具说明也未补齐。独立完整评分未通过。[用量与评分](evidence/receipt.json) · [分项复验](evidence/component-checks.json)

全量 Rust 测试、格式、严格 Clippy、离线任务 20/20、写后恢复 4/4 和签名 Messages 恢复通过。[离线任务](evidence/offline.json) · [恢复验证](evidence/recovery.json)
