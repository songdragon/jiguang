# JG-0338 普通任务循环与工具授权

2026-12-09 · 待 review

[任务索引](../README.md) · [批准的设计](../engineering-acceptance/long-task-harness-design.md#重构设计待评审) · [原冻结 C2 结果](../JG-0337-model-request-policy/README.md#双模型真实结果)

## 背景与目标

冻结 C2 的 Flash 实测在方案受理前消耗约 64 万累计输入 token，最终只写入模块声明；GLM 在首写前遇到缺用量超时。吉光应让模型负责工程推导，在一次可验证切片上尽早拿到反馈。运行时继续使用既有权限、工具版本与快照验收，保留完整方案和历史续跑能力。

## 实现路径

| 入口与职责 | 代码和边界 |
| --- | --- |
| CLI 选择 | `run` 的默认 `auto` 使用 `adaptive`。已记录的同模型历史 profile 续跑照旧。已接受方案跨模型保持工作流。内置 demo 的旧转录作为教学与兼容入口保留。 [CLI profile](../../../crates/jiguang-cli/src/commands.rs#L483) |
| 普通任务 | 同一 Core 循环采样，读取、修改后按登记合同执行相关检查。优先已声明的触发项和行为检查，通用编译或单项检查作为后备。失败回执随历史返回，结束仍核对登记义务与实时快照。 [Core](../../../crates/jiguang-core/src/run.rs#L661) |
| 权限 | 模型可调用的工具来自当前作用域目录。普通 patch 用账本中当前路径和 SHA 的成功读取回执核对，仍通过执行器的实际工作区、命令权限、隔离与写入时的版本校验。历史定向修复在选择证据时产生编辑范围，之后的 Prompt 拼接和检查点只影响呈现。 [调用准入](../../../crates/jiguang-core/src/run/tool_admission.rs) · [定向修复请求](../../../crates/jiguang-core/src/context/verification.rs) |
| 完整方案 | 模型按任务要求或工程依赖调用 `submit_solution`，仅在第一活动步骤要求立即绑定源码。后续步骤允许延迟绑定，活动时由成功读取回执构造原 `plan_change`。旧协议的实际权限、回执和严格字段校验沿用。后续切片仍声明候选入口与写入路径，延迟绑定的是源码回执及 SHA。 [方案调度](../../../crates/jiguang-core/src/run/solution.rs) |
| 上下文与计量 | 沿用模型绑定和原生协议编码。区分输出目标与最低可用额度，累计 token 压力触发安全试算。缓存稳定性、实际 token 和计费继续由回执或原代理核对。已登记的高推理请求缺用量时保留预留并停止。 [请求准入](../../../crates/jiguang-core/src/run/request.rs) |

## 验收

- 普通任务用 Fake 经真实 CLI 从一次读取到一笔实质修改，在当前快照上自动运行相关检查。覆盖多验收项、无预读修改、过期 SHA、真实命令失败后的修复和复验。
- 冻结 C2 复用原清单及裁判，经本机 Responses 和 Messages 夹具验证。方案先绑定第一步，第二步再取证。编译失败走局部修复，设计反例走方案修订。
- 以真实文件写入、快照与独立评分为依据报告。模拟响应和计量回执不作为真实模型表现或费用证据。逐轮正文、私有夹具和隐藏裁判留在本机。

## 整体复核

1. 默认 CLI 入口仍进入同一个 `drive`，读取和修改走已有事件及工作区执行器。普通任务无方案也能进入检查，检查失败后由模型决定修法。已接受完整方案时恢复步骤及关联快照。
2. Prompt 的局部历史与窗口检查点可换序。动作范围来自原回执选择和运行时目录，旧版本、越界动作与不同参数的命令均有负对照。完成门仍检查对应任务版本、命令和当前快照。预算耗尽后已通过的同一快照可续跑收尾。
3. 历史 Profile 继续读取旧账本及工具协议。按 JG-0016 的 Rust AST 显式分支口径，`drive` 从 207 到 219，`prepare_candidate` 从 245 到 259。新工具准入和写后检查函数各在 10 以内。普通执行路径绕开了旧 Profile 的题型专用编排，共用调度和请求函数仍是复杂度热点。

[复杂度口径](../foundations/complexity-metric.md#验证与结果) · [验证证据](#验证证据)

## 验证证据

- `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` 通过。
- 最终构建的 `cargo test --workspace --locked --offline -- --test-threads=1` 共 507 项通过，2 项沿用原来的忽略设置。并行运行期间一次历史格式恢复夹具收到 macOS 进程组退出确认的 `EPERM`，串行在同一源码通过。
- `jiguang demo --profile adaptive` 由 Fake 用第 1 轮读取、第 2 轮落盘并自动通过行为检查，第 3 轮结束。集成测试另核对两项登记检查、三个无效写入提案、命令授权，以及续跑时的零重复工具执行。
- C2 冻结清单为 `7ec7196ae24fc0ff3140f7f191b71c233457e10828129fb62a5015dfe1fa171e`，驱动及请求计数器封存摘要分别为 `712e9b7d9e260ef014262f6647c3bcbcb1fa02f7c204b72f7611d2d5a9799c05`、`504c4ec413df024e913baf1320edd3e0cfcdd8995c773e79e3b47271e72d56ca`。两条路径沿用原工作区范围、Cargo 许可、原代理拦截和原裁判，模型供应商请求数为 0。

离线复现入口使用 [C2 回放脚本](../../../evals/paired/replay_c2_solution.py)。用同一当前构建编译出 `coding_pair_probe` 与 `request_meter` 后复制到固定位置。传入 `--adaptive --metered-preflight --request-meter <sealed-request-meter>`，`--driver` 指向封存驱动，`--freeze` 使用原清单，`--output` 是原私有根内的新目录。模型与场景组合为 `--models glm-5.4 --scenario compile_repair` 和 `--models deepseek-flash --scenario solution_revision`。


| 冻结 C2 Fake 路径 | 首笔实质落盘 | 首个通过行为检查的快照 | 模型回合 | 独立验收 |
| --- | ---: | ---: | ---: | --- |
| GLM-5.4，编译失败后局部修复 | 4 | 6 | 11 | 通过，隐藏行为 11/11 |
| DeepSeek Flash，行为反例后修订方案 | 4 | 4 | 12 | 通过，隐藏行为 11/11 |

两条路径均在第 3 轮自动派发账本投影，后续才为 CLI 步骤绑定源码。GLM 首次编译退出 101，经定向读取后修复；Flash 的第 6 轮 CLI 行为检查失败，第 8 轮接受版本 2 并自动派发。两条最终快照均通过登记的编译和格式检查，独立裁判的格式、严格 Clippy、全仓回归和构建均通过。一条轨迹触发累计预算检查点，继续完成。首改轮次用于核对预定工具流程，真实模型的首写速度和通过率尚无新数据。 [离线证据摘要](evidence/offline.json)

[冻结 C2 真实对照结果和分析](live-c2.md)使用同一封存构建对比 JG-0337 的已有真跑次。
