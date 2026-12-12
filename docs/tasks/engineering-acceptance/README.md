# 工程交付与独立验收

## 工程验收合同

长任务通过任务文件登记目标、约束、验收 ID、命令、写入触发点及必要的产物或结构。精确命名 Rust 用例须真的运行并通过。macOS 可用隔离行为或隔离 Cargo 测试，以只读候选副本、独立构建输出和前后快照证明对应版本。正式独立评分在干净冻结树复跑，隐藏裁判留在本机。 [任务文件示例](task-file.md#任务文件示例) · 隔离实现（候选工作区的 `crates/jiguang-platform/src/tools/isolated.rs`） · [独立 holdout](independent-holdout.md)

H3 的反例在构建、行为、格式、严格 Clippy 及 358 项回归均绿时仍未完成要求的模块拆分。登记结构检查后，三种本机协议能从结构失败触发方案修订并通过。用真实预算停止后以同一账本续跑，也都完成模块拆分并通过独立评分。 [H3 续跑与评分 JG-0332](h3-structure-resume.md) · [长任务总体设计](long-task-harness-design.md) · [外部评审](long-task-harness-feedback.md)

## 冻结任务与独立评分

| 题组 | 已保存结论 |
| --- | --- |
| JG-0223，三模型六题真实配对 | 吉光和最小循环各 0/18，36 次运行中 34 次无补丁。原评测给每臂 26k 累计 token 和 32,000 字节输入上限。 [逐题结果](six-task-paid-results.md) · [用量和评分](evidence/0223-results.json) |
| 冻结 C1，SWE-bench Flask | 三种协议的离线流程能提交方案、自动派发、收到真实本地行为失败并修复。独立评分是修复 1/1、回归 59/59。已有相同账本下的进程中断恢复和外部编辑对照。 [中断恢复 JG-0328](c1-interruption.md) · [完整方案 JG-0325](../JG-0235-tool-validation-recovery/evidence/0325-local-verification.json) · [四产品首轮对照](c1-product-comparison.md) |
| 冻结 C2，预算报告 | GLM 历史真实运行通过 11/11 的行为要求，格式与严格 Clippy 失败。之后在原补丁上通过离线定向修复与独立复判。 [实际 C2 续跑](../JG-0235-tool-validation-recovery/glm-c2-continuation.md) · [质量复验 JG-0324](../JG-0235-tool-validation-recovery/evidence/0324-local-verification.json) |
| H2，多文件恢复 | 已验证跨进程中断对账、模型切换、实际公开失败后修复和独立评分。 [中断对照 JG-0251](evidence/0251-recovery.json) · [完整路径 JG-0261](evidence/0261-structured-holdout.json) |
| H4，保留工程题 | 同一候选、本机三协议各跑两种循环，六臂共 51 次本机请求，六臂独立验收通过。 [预检 JG-0275](evidence/0275-h4-offline-delivery.json) · [当前逐轮审计 JG-0331](h4-turn-audit.md) |

原 C 阶段只授权 GLM，报告带冻结条件、真实终态与费用。 [C 阶段初次对照](stage-c-glm-results.md) · [公平配对方法](frozen-pair-method.md) · [验收脚本](../../../evals/paired/README.md)

## H4 真实配对边界

独立裁判按补丁评判。比较吉光与最小循环须共享同一模型、题目、初始树、授权、额度和停止规则。首笔落盘、写后行为通过、完整独立通过及运行状态分列。每笔请求先预留，供应商有完整终结用量后结算。缺量或超额停整批，保留已生成补丁，关闭自动补跑。真实模型运行需要获准的计划摘要。 [计量方式与预算](h4-metered-plan.md) · [逐轮账本及缓存审计](h4-turn-audit.md)

[三方独立评审与方案对比](harness-review-comparison.md)记录落账恢复、终审前缀和评测质量合同的改进顺序。

## 历史长任务迭代

两道冻结的吉光自开发题是长行搜索和事件分页。旧阶段反复遇到首次写入前源码不可见、修复请求无法准入、已有功能但回归未覆盖、终审费用不足等问题。较早的 JG-0091、JG-0113、JG-0198 矩阵用于保留基线。JG-0213 的真实冷启动中，Sol 两题独立评分均为 6/6，搜索的故障注入仅通过 2/3，Flash 与 GLM 两题均未完成。该结果取自旧构建和指定预算。当前 H4 的主要价值是重做统一协议、任务与工程验收方法。 [JG-0091](evidence/0091-matrix.json) · [JG-0113](evidence/0113-matrix.json) · [JG-0198](evidence/0198-matrix.json) · [JG-0213 与桌面对照](evidence/0213-comparison.json)
