# JG-0161 搜索回归要能发现原始缺陷

[任务索引](../README.md) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

Flash 此前通过了五项登记验收和 6/6 独立评分，但新增测试使用短行，原始实现也能通过。GLM 的生产行为与编译随后通过，生成的测试仍有两处运行失败。本任务要求把每份补丁的独立评分与测试对原始缺陷的检出能力一起记录。 [Flash 原反例](../JG-0160-rebuild-generated-fixtures/evidence/coverage/original-probe.json) · [GLM 上一检查点](../JG-0159-baseline-regression-delivery/README.md#过程与结果)

- [x] 复用 Flash 补丁，通过 Fake 的持久化工具结果覆盖匹配出现在字节 512 之后的长行。同一回归在候选实现上应通过，在原实现上应失败。
- [x] 用同一份补丁比较 GLM 修复消息，保留两处真实断言失败、样本构造和同一文件的 Clippy 诊断。
- [ ] GLM 修复样本和断言后，用独立构建目录重验编译、行为和新增回归。将原始实现探针纳入结果。
- [x] 沿用冻结题面和桌面证据，记录实报用量、候选终局和独立评分。

## 过程与结果

Antigravity 的冻结补丁通过 6/6，单独把它的测试放到原始实现时，测试执行并因搜索结果条数断言失败。ZCode 的冻结测试在原始实现上也触发条数断言，但其完整候选的回归和严格质量仍未通过。两个桌面应用的输入、回复、补丁和评分继续复用。 [Antigravity 原始实现探针](evidence/antigravity-original.json) · [ZCode 原始实现探针](evidence/zcode-original.json) · [冻结清单](../JG-0073-blind-self-development/evidence/desktop-baseline/manifest.json)

Flash 从原有 6/6 检查点常规续作，两次请求消耗 10,419 token，最终提交了绝对读取路径，工具拒绝执行。随后使用已登记测试的定向修复，新增长行回归在独立构建中通过，并检出原实现会截掉匹配的问题。定向运行本身终局为 `BudgetExhausted`，详细过程与评分见 JG-0162。 [常规续作事件](evidence/flash-unscoped-events.jsonl) · [Flash 定向修复](../JG-0162-scoped-regression-repair/README.md)

GLM 同一失败检查点的离线请求从 20,993 降至 11,709 字节。新消息保留两处断言位置 184、123，附上两处同文件 Clippy 位置 92、108，并提供带版本号的测试片段。第一次真实尝试在 15,100 token 本地上限下预留不足，消耗 0 token。缩短诊断摘录后以相同上限发出 12,795 字节请求。GLM 实报 3,845 token，改掉了多余生命周期，但把 `let` 插进 `format!` 参数，导致编译、格式、严格质量和回归未通过，生产行为与独立行为仍通过。 [离线对照](evidence/glm-replay.json) · [复现](evidence/replay_glm.py) · [真实调用事件](evidence/glm/events.jsonl) · [补丁](evidence/glm/candidate.diff) · [独立评分](evidence/glm/grade.json)

后续从 GLM 最近的可编译检查点继续，保留当前失败补丁作为新的语法回归证据。GPT-6.2 Sol 沿用已记录结果，本任务未新增调用。 [GPT 实跑证据](../JG-0152-action-and-fixture-evidence/evidence/comparison.json)

从可编译检查点继续后，GLM 的独立评分恢复到 3/6。新增回放定位到测试样本与相邻断言的投影缺口，实际续作的两份候选及回执归档在 JG-0164。 [后续实验](../JG-0164-fixture-assertion-context/README.md)
