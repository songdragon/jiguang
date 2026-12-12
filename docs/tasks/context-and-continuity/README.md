# 模型上下文与续跑

## 上下文与预算

[长任务上下文与模型策略](model-window-design.md)是窗口准入、压缩、恢复、缓存和计量的统一设计。[本地任务记忆与上下文投影](model-window-design.md#4-本地任务记忆与上下文投影)说明资料引用的目录、加载时机及换窗和重启后的恢复。

- 选用模型版本窗口策略。未知版本按兼容和就近规则回退。请求准入分别检查单次窗口、输出预留、累计任务用量和外部计量预留。实际回执用于结算，未知用量继续占预留。显式用户限额跨模型续跑保留，来自原模型的默认值则按新模型重绑。 [设计及第一阶段](model-window-policy.md) · [换模型回归 JG-0309](evidence/0309-local-verification.json)
- 检查点压缩可恢复的探索和只读批次。保留任务契约、项目规则、工具协议、当前版本源码、失败诊断、日志续读位置，以及未结算的副作用。路径、SHA、确切行号及证据 ID 一起投影。精简收尾请求保留验收事实，并按已授权的剩余修改与检查控制工具。 [预算和投影设计](budget-aware-projection.md) · [只读批次 JG-0316](evidence/0316-local-verification.json) · [项目规则 JG-0315](evidence/0315-local-verification.json)
- 同一任务、恢复范围与工作区匹配时，续跑沿用已登记的供应商超窗拒绝和紧凑重试。作用域有变化时重新评估。结构化修复将稳定的任务和工程规则作为独立数据块，动态诊断随后附加。三种本机协议的稳定块均为逐字节相同的 876 字节。 [续跑 JG-0329](evidence/0329-local-verification.json) · [稳定前缀 JG-0330](evidence/0330-local-verification.json)

## 实际窗口与缓存结果

| 验收 | 结论 |
| --- | --- |
| A 阶段，真实缓存探针 | 三模型在约 61k 输入上的热请求缓存读取均超过 99.6%，早期前缀变化对照为 0%。Flash 两次热请求多输出标签，严格工具/答案验收为 2/4。 [完整结果与用量](stage-a-results.md) |
| B 阶段，真实长窗与裁剪 | Flash 实报近窗输入 962,658，GLM 935,361，Sol 实报 240,223，因本地预检未发送 Sol 近窗请求。三模型通过写后恢复且分别只写入一次。 [完整结果与用量](stage-b-results.md) |
| Sol 近窗 | 封存近窗请求，已在本机验证计数和生成的预算与边界。实际供应商近窗生成仍待实测。 [封存口径](sol-near-window.md) · [执行夹具](evidence/0298-offline-execution.json) |
| B 历史回放 | 当前时点的候选离线重放 14 份原生历史回复，三条恢复路径分别只写入一次。 [回放与验收 JG-0322](evidence/0322-local-verification.json) |

A/B 的供应商回执来自固定探针和夹具。真实长程编码的上下文分布、缓存命中和通过率按新的盲测单列。 [A/B/C 评估合同](provider-evaluation-plan.md) · [H4 逐轮审计](../engineering-acceptance/h4-turn-audit.md)
