# JG-0160 让生成失败的回归使用真实测试夹具

[任务索引](../README.md) · [Flash 编译失败检查点](../JG-0157-compiler-opening-anchor/README.md) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

Flash 已补齐测试文件的闭合括号，编译仍报告不存在的模块和多个类型。局部只改第一条错误无法替换整组虚构帮助接口。

- [x] 仅在任务新建的登记测试中，遇到同一文件的缺失模块及至少两种未定义类型时，检查完整文件与已观察的真实 CLI 夹具。
- [x] 完整源码可验证时，只开放精确版本和行范围的一次编辑。请求保留原任务与真实 Fake 接口，执行后登记验收重新跑。
- [x] 保存实际 Flash 补丁并用原始实现验证回归能否揭示旧故障。发现的覆盖问题转到 [JG-0161](../JG-0161-regression-adequacy/README.md)。

## 过程与结果

离线重放中，普通编辑只看到第一条编译错误周围的范围。新路径读取完整生成文件并将编辑限定在当前版本第 1–275 行，模型请求从 10,932 降至 7,517 字节。测试重建时使用现有 Fake 脚本与事件协议。 [离线回放](evidence/replay.json) · [复现](evidence/replay.py)

Flash 实报 3,414 token 替换了不可编译的测试，授权的单文件格式化后五项登记检查全部通过。独立反例表明这条测试在原始实现上也通过。它验证了 Fake 搜索的持久输出，实际样本采用短行。随后一次复核实报 10,166 token，补齐了缺失的工具描述，固定独立评分达到 6/6。最后候选的测试内容 SHA-256 与原始实现探针使用的测试完全一致，覆盖缺口仍存在。 [调用回执](evidence/receipts.json) · [最终候选](evidence/coverage/candidate.diff) · [独立评分](evidence/coverage/grade.json) · [原始实现反例](evidence/coverage/original-probe.json) · [反例复现](evidence/test_on_original.py)

本轮吉光构建通过格式、严格 Clippy、252 项 Rust 测试、20 道离线题、4 道写后恢复和 8 个签名 Messages 场景。
