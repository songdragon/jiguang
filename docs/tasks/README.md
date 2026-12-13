# 吉光开发任务

## 当前状态

当前版本见 [JG-0349 自然语言契约与离线验收](JG-0349-natural-language-contracts/README.md) 和 [操作与边界](../project-workbench.md)。[跨项目独立盲测](JG-0349-natural-language-contracts/README.md#跨项目独立盲测)未通过，三类自动解释在普通构建只展示推导结果。此前的设计与验收见 [JG-0348 业务契约与补测写回](JG-0348-business-contracts/README.md)、[JG-0347 真实模型自动补测对照](JG-0347-live-strengthen/README.md)、[JG-0346 给存活的变异补测试](JG-0346-strengthen-tests/README.md)、[JG-0345 变异测试](JG-0345-mutation-testing/README.md)、[JG-0344 单个测试的执行证据](JG-0344-runtime-evidence/README.md)、[JG-0343 行为、代码与测试的自动关联](JG-0343-behavior-discovery/README.md)、[JG-0342 工作台执行与交付可靠性](JG-0342-workbench-reliability/README.md)、[JG-0341 项目知识、同会话执行和复验](JG-0341-project-intelligence/README.md) 和 [JG-0340 项目工作台](JG-0340-project-workbench/README.md)。原有循环的证据见[已有结果与问题](current-status.md)。

## 开发主题

| 主题 | 记录 |
| --- | --- |
| 基础循环与模型接入 | 读改验、协议、文件安全、CLI 合同与早期真实验收。[基础与模型适配](foundations/README.md) |
| 上下文与续跑 | 模型窗口、预算、裁剪、缓存和跨 Run 恢复。[上下文与续跑](context-and-continuity/README.md) |
| 方案、工具与恢复 | 工程方案自动交接、字段诊断、写后复验与 C2 实测。[工具协议与恢复](JG-0235-tool-validation-recovery/README.md) |
| 工程交付与独立评估 | 固定题、独立裁判、回放和真实对照口径。[工程验收](engineering-acceptance/README.md) |
| 桌面对照 | Antigravity、ZCode 的题面、回复、最终补丁和评分。[桌面基准](desktop-benchmarks/README.md) |

近期证据来自当时封存的候选构建。文档中标为候选工作区的实现与回放工具随候选源码交付。

长任务循环重构与离线验收见 [JG-0339 长程编码循环重构](JG-0339-long-run-loop/README.md)。首笔修改的上一版设计及其真实基线见 [JG-0338 定位、修改、验证](JG-0338-adaptive-harness/README.md)。

当前模型调用重构与实测见 [JG-0337 高推理请求、计量和工具接续](JG-0337-model-request-policy/README.md)。

## 后续记录方式

- 可独立验收的交付仍按 [模板](_template/README.md) 建任务目录。新任务由 JG-0333 起编号，登记范围和完成条件。
- 同一目标的排查、补丁迭代、失败再修、预检和复验写在同一目录。主题首页记录关键决定、最终通过项和未通过项。
- 保留能复核结论的实际命令、构建或冻结清单标识、最终评分、逐次用量和必要的反例。供复验直接读取的输入留在可用位置。原始请求、重复日志和中间补丁留在本机评估输出目录，按需清理。
- 此处汇总原 JG-0001 至 JG-0332。查找原先已提交的逐步记录可运行 `git ls-tree -d 64eb281 docs/tasks/ | rg JG-NNNN`，再用 `git show 64eb281:<原路径>/README.md`。常用入口见[评估目录](../../evals/README.md)。
