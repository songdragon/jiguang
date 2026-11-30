# 吉光开发任务

每个任务有一个目录。点击任务 ID 查看它的背景、验收条件、过程与验证结果。
这里维护执行状态，阶段目标见 [技术架构](../architecture.md#8-第一阶段开发计划)。

## 任务索引

| ID | 任务 | 优先级 | 状态 | 依赖 |
| --- | --- | --- | --- | --- |
| [JG-0001](JG-0001-p0-1-agent-loop/README.md) | P0-1 最小 agent loop | — | 已完成 | — |
| [JG-0002](JG-0002-preserve-concurrent-edits/README.md) | 保留文件覆盖期间的并发编辑 | 高 | 待办 | — |
| [JG-0003](JG-0003-git-filter-trust/README.md) | 明确 Git 过滤器的执行边界 | 高 | 待办 | — |
| [JG-0004](JG-0004-workspace-scan-cancellation/README.md) | 工作区扫描响应超时和取消 | 中 | 待办 | — |
| [JG-0005](JG-0005-demo-artifacts/README.md) | 使命令退出后的 demo 证据可查 | 低 | 待办 | — |
| [JG-0006](JG-0006-p0-1-model-providers/README.md) | P0-1 补齐 Fake、OpenAI 和 DeepSeek | 高 | 已完成 | JG-0001 |
| [JG-0007](JG-0007-model-interface-and-research/README.md) | P0-1 模型接口设计与支持调研 | 高 | 已完成 | JG-0006 |
| [JG-0008](JG-0008-replaceable-ai-client-design/README.md) | 可替换 AI 客户端架构设计 | 高 | 已完成 | JG-0007 |

## 更新方式

从 [模板目录](_template/README.md) 创建 `JG-NNNN-<slug>/`，使用下一个可用编号并在上表登记。
编号和目录路径随任务保留，优先级和依赖按工作需要更新。状态使用「待办」「进行中」「阻塞」「已完成」。
阻塞原因和关键取舍记录在任务首页。

已完成任务保留原始目标和验收记录。后续工作有独立目标时创建新任务，并从原任务链接过去。
可运行的 agent 评估用例见 [评估目录](../../evals/README.md)。
