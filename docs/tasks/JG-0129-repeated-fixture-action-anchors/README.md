# JG-0129 为重复的回归动作提供唯一源码锚点

[任务索引](../README.md) · [上轮工具失败](../JG-0128-fake-regression-contract/evidence/deepseek/ledger-summary.json)

## 背景与实现

Flash 已找到实际的 `query` 参数，但两处测试里用于替换的旧文本相同，平台拒绝了有歧义的补丁。运行时从同一版已观察的源码为重复动作寻找唯一的邻接片段，并在请求中给出精确可用的旧文本，两处改动可以同批提交。空改动在定向修复阶段给出更直接的错误。

## 验证和结果

- [x] 在真实检查点的回放中保留第 168、209 行的不同锚点。将同样两个旧片段用于独立临时工作区，通过本地 Responses 夹具和正常 CLI 入口提交一条版本化编辑，确认原子应用两处替换并通过文件内容验收。原官方候选补丁保留。
- [x] 用同构建运行一次 Flash 续作并保存实际补丁、调用和独立评分。
- [x] 为 GPT-6.2 Sol 和 DeepSeek Flash 准备两道题各一份干净工作区，复核起始树、题面和冻结桌面结果。
- [ ] Flash 完整交付通过，两款模型的冷启动评分得到验证。

官方续作追加上限 11,000 token，实报 **7,293 token**。模型同时输出了两个有唯一锚点的替换、一个仍然歧义的短替换和多条无效替换。平台因歧义拒绝整批，下一条回复的参数不符合 schema，候选未产生新写入。请求的证据已足够供本地夹具执行，仍需降低模型组装精确旧文本的负担。此续作链累计实报 **75,981 token**，计入此前旁支后的同题总量为 **92,597 token**。[本地回放](evidence/replay.json) · [工具执行](evidence/exercise.log) · [官方账本](evidence/deepseek/ledger-summary.json) · [独立评分](evidence/deepseek/receipt.json)

四份冷启动工作区在同一候选二进制、固定树和 30,000 单题上限下准备完毕，未调用官方模型。模型完成率仍采用原独立评分，桌面样本直接沿用冻结记录。[冷启动清单](evidence/cold-matrix-plan.json)

严格 Clippy、格式、218 项 Rust 测试、离线 20/20、4/4 恢复和签名 Messages 回放通过。全量 Rust 测试首跑有一条时间敏感的初始扫描取消测试失败，随后全量重跑通过。[离线结果](evidence/offline.json) · [签名恢复](evidence/recovery.json)

下一项见 [JG-0130](../JG-0130-versioned-multi-range-repair/README.md)。
