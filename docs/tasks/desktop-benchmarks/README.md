# Antigravity 与 ZCode 基准

## 桌面对照与原始材料

- 冻结的长行搜索和事件分页保留完整题面、原始输出、最终补丁、独立评分与清单。后续比较可用已保存的输出与原评分。 [逐题原件与校验清单 JG-0073](evidence/0073/desktop-baseline/README.md) · [桌面结果汇总](evidence/0073/desktop-results.json) · [吉光真实对照](evidence/0073/official-matrix.json)
- 公开 Rust 题 semver 和 percent-encoding 的两轮桌面记录保留输入、最终附录和补丁。 [首轮回执 JG-0034](evidence/0034/desktop-round-receipt.json) · [复跑提示与最终输出 JG-0053](evidence/0053/native-rerun/desktop-runs.md) · [复跑独立对照](evidence/0053/native-rerun/comparison.json)
- 原讨论要求区分无意义的反复读取和为恢复源码证据的补读，并在写后尽早运行真实回归与严格质量检查。 [共同题面](evidence/0073/discussion-input.md) · [Antigravity](evidence/0073/discussion-antigravity.md) · [ZCode](evidence/0073/discussion-zcode.md)
- 长任务 harness 设计评审的最终输入输出按原任务号保留。 [JG-0191 输入](evidence/0191/review-input.txt) · [Antigravity 回复](evidence/0191/antigravity-reply.md) · [ZCode 回复](evidence/0191/zcode-reply.md) · [后续工程设计与评审](../engineering-acceptance/release-design-review.md)

早期评分器的脚本依赖当时的仓库布局。如需对旧记录重新运行旧脚本，用索引所列 Git 版本恢复对应评估目录。当前评估使用[现行入口](../../../evals/paired/README.md)。
