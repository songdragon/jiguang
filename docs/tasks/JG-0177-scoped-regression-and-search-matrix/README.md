# JG-0177 搜索冷启动对照与受限回归修复

[任务索引](../README.md) · [预算校准与编译修复现场](../JG-0176-budget-for-regression-delivery/README.md)

## 目标与验收

- [x] 使用同一冻结构建，以共同的 26,000 token 上限和公开验收运行三模型搜索冷启动。保留任务、模型、预算、账本、补丁和独立评分。
- [x] Flash 从原编译失败快照落下有效修复。GLM 可通过显式独立审查发现进入受限回归修复。该入口对当前版本、命名文件、可见旧文本和写后验证执行既有约束。
- [x] GPT 在原冷启动余量中恢复完整终审，保留五项登记检查和独立反例，记录机器实际裁决。
- [ ] 清除三模型各自剩余的搜索交付缺口。分页仍需用同一冻结构建完成三模型冷启动。桌面端独立采用已归档结果。

## 统一搜索冷启动

三例由 `87ab54a` 的同一个吉光二进制启动。题面、初始树、各自原有 profile、检查及机器终审开关随清单冻结。执行期间的代码变动只参与下文续作。 [试验清单](evidence/cold-search/manifest.json) · [三例账本与评分汇总](evidence/cold-search/matrix.json)

| 吉光与模型 | 独立验收 | 机器结算 | 实报 token |
| --- | --- | --- | ---: |
| GPT-6.2 Sol | 6/6，三个命名文件均已交付 | 终审受本地输入预留限制 | 19,584 |
| DeepSeek Flash | 无改动，交付范围未通过 | 请求提供源码后结束 | 20,797 |
| GLM-5.4 | 写入实现。公开行为与编译通过，格式与质量失败，测试和说明未交付 | 任务预算耗尽 | 23,964 |

Flash 的下一请求回放确实同时携带了匹配调用和辅助函数定义，版本一致，并且只提供受限编辑与请求输入工具。模型答复要求再读源码。此证据将后续调查集中到如何处理重复索取已给出的证据。Antigravity 搜索通过、ZCode 搜索未通过，均复用原始结果。 [Flash 回放](evidence/replay.json) · [桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 后续同快照验证

**GPT 搜索终审。** 冷启动余 6,416 token。重放一次带完整 diff 的终审时，旧构建预留约 15,860 输入。新代码可在精准编辑样本不足时使用同任务、同模型和相近尺寸的普通请求回执，预留 5,094 输入，仍保留 8,546 字节的完整差异和五项登记检查。真实复审实报 4,043 token，未修改补丁。反例确认 GPT 的测试可拒绝“只截取行首”的故障。机器审查进一步发现，测试会去掉预览开头的一个空格，且没有用同一行的多个匹配验证第一处匹配。已持久化 `repair_regression`，余量 2,373。 [请求回放](evidence/replay.json) · [反例](evidence/gpt-closeout/gpt-prefix-mutant.log) · [机器裁决](evidence/gpt-closeout/events.jsonl)

**Flash 搜索编译修复。** 上轮增强的工具参数提示在最新快照通过实际工具解析，模型提交了包含共享函数与搜索调用点的原子补丁。登记编译和公开行为均通过，严格质量仍报告三处 `unused_mut`。这次续作补给额度 6,200，实报 3,010。 [账本](evidence/flash-repair/events.jsonl) · [补丁](evidence/flash-repair/candidate.diff) · [质量检查](evidence/flash-repair/flash-quality.log)

**GLM 搜索测试修复。** 显式提交独立反例后，即使使用基础 profile，吉光也能从当前版本生成仅涉及指定测试的编辑，由运行时转成带 SHA-256 前置条件的补丁。越界路径、过期版本和有效编辑由 CLI 自动化用例覆盖。真实修复实报 3,499 token，只改动指定测试。原执行期间复用了早先故障注入占用过的 Cargo 目标目录，行为结果异常。把该目录迁出并使用新目录重新编译，公开行为通过。新测试仍将 `tool_started` 的工具名认作顶层字段，实际位于 `intent.call.tool`，独立复跑确认失败于事件定位。 [反馈](evidence/glm-repair/glm-repair-input.txt) · [真实账本](evidence/glm-repair/events.jsonl) · [隔离后的行为](evidence/glm-repair/glm-fresh-behavior.log) · [隔离后的回归](evidence/glm-repair/glm-fresh-regression.log)

本轮冷启动共 **64,345 token**，续作 **10,552 token**，合计 **74,897 token**。每个冷启动和续作都保留自己的构建或账本。下一轮继续沿用桌面材料，针对已观察到的缺陷执行相应反例，减少重复冷启动。

当前构建通过格式检查、严格 Clippy、270 项 Rust 测试、20 项 Fake 任务和 8 个 Messages 签名前缀场景。4 项 Fake 中断均恢复。ZCode 窗口查询返回 0，应用里的临时项目尚待核对后清理。

[JG-0178](../JG-0178-repair-verified-search/README.md) 记录机器发现的回归缺口、故障注入结果和三模型的原账本续作。
