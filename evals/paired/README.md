# 吉光与最小 agent loop 的配对评估

配对评估比较同一模型下两套循环。题目和裁判按 [JG-0222](../../docs/tasks/engineering-acceptance/frozen-pair-method.md) 管理。首次运行使用本地 Fake 脚本，观察完整的编排、交付与评分链。

## 题目和冻结输入

[cases.json](cases.json) 保存作品范围、原始 Git commit/tree、共同预算和配对顺序种子。[frozen.json](frozen.json) 保存题面、Cargo.lock、参考补丁、Fake 动作、裁判代码与实际运行环境的校验值。初始树通过 `git archive` 进入新的 Git 仓库，固定的合成提交使配对双方的 HEAD 一致，也隔离原仓库的未来提交、分支、远程和本机配置。

六道题从吉光和 Baize 实际源码构造。题目按缺陷、功能和重构各两道分层，采用真实代码与独立补丁验收。这批是本地保留集，没有计入任何一个公开标准集的分数。[标准集调研](../../docs/standard-software-development-benchmarks.md)

隐藏验收和参考补丁存于本机忽略目录 `.private-v1`。将其和运行报告复制到私有存储时保留冻结清单。工作仓库只有被冻结的源代码。离线 Fake 的同一动作脚本由运行器在外部为两臂分别准备。将来真实模型的调用不携带该脚本、隐藏评分代码、另一个臂的轨迹或题解。

## 本地离线运行

需要当前冻结的 macOS 与工具链、这两个 Git 仓库、已缓存的 Cargo 依赖，以及完整的私有裁判包。CLI、公开验收与独立评分子进程使用 macOS 沙箱，评分侧原有测试允许本地回环以运行协议夹具，外网连接一律禁止。Agent 进程额外禁止读取私有裁判目录。本地运行器只连接 Fake provider。

```sh
cargo build --locked --offline -p jiguang-cli
python3 evals/paired/run.py \
  --binary target/debug/jiguang \
  --jiguang-repo . \
  --baize-repo /path/to/baize \
  --private evals/paired/.private-v1 \
  --cache /tmp/jiguang-paired-cache \
  --out /tmp/jiguang-paired-run
```

指定尚不存在的输出目录，使用 `--case` 选择单题。报告包含每题程序状态、模型和工具调用数、补丁哈希，以及独立评分。每次评分用一份新源树应用候选补丁。构建与测试目标目录保留为依赖缓存，运行与评分的源码树相互独立。

`jiguang run --minimal-loop` 切换到最小循环，只支持一次全新的 Run。它追加原生调用批次和工具结果，达到输入上限时停止。`Completed` 表示模型提出结束，独立验收仍可能失败。普通吉光一臂显式启用 `--review-before-completion`，仅登记公开的编译检查；两组的最终评分均由外部裁判判定。

## 三协议配对预检

`replay_pair_readiness.py` 使用冻结的公开 C1、已有的独立评分镜像和当前桥接候选。两臂用共同支持的 baseline-v2、相同窗口、授权与预算。模拟轨迹负责验证入口是否通到首笔有效修改及交付。保留旧 32,000 字节上限作为负对照，汇总实际请求大小、预算预留、前缀指纹和独立评分。 [预检与范围](../../docs/tasks/context-and-continuity/README.md#实际窗口与缓存结果)

```sh
cargo build --offline --locked -p jiguang-platform --example coding_pair_probe
python3 evals/paired/replay_pair_readiness.py \
  --freeze "$JG_C_FROZEN" --driver target/debug/examples/coding_pair_probe \
  --output "$JG_PAIRED_OUT"
```

`JG_C_FROZEN` 指向阶段 C 的原始本机冻结清单，输出为同一私有根下的新目录。该入口只消费本地模拟响应。

### 最小循环的完成门对照

`replay_completion_gate.py` 在冻结公开 C1 上比较同一最小循环的两种结束方式。两臂在首次结案以前沿用相同的 Native SSE 响应、工具和预算。带完成门的一臂遇到漏验收时本地执行已登记检查，实际失败则回填诊断并重启模型决策。官方裁判独立评分各最终补丁。 [对照方法及复现命令](../../docs/tasks/engineering-acceptance/README.md#工程验收合同)

`replay_structured_c1.py` 在同一题上验证三个协议的方案受理、步骤派发、写后失败、复验与官方评分。包含 C1 官方评分的本机运行共享冻结容器名称，按顺序执行。 [同一候选的 C1 验收](../../docs/tasks/JG-0235-tool-validation-recovery/README.md#记录来源与演变)

## 独立评分

裁判先核对候选补丁能应用且只改允许的普通文件，再运行原有测试、格式、Clippy、隐藏行为用例与适用的重构结构检查。保留原始树这一反例。修复和功能题应让它无法通过隐藏行为，重构题应保留原行为但不满足提取后的结构。运行中的 `verify` 命令只给双方提供公开反馈。评分结果与 Run 的终态分别记录。

`replay_c2_quality.py` 用真实历史 GLM C2 补丁和当前 CLI 离线复验严格 Clippy 收尾。修复后的补丁继续由原冻结裁判检查。 [复现及结果](../../docs/tasks/JG-0235-tool-validation-recovery/README.md#记录来源与演变)

### 新工程保留题

JG-0247 另用一份冻结源码和三个私有题目目录。使用 `holdout.py` 校准原始树、参考补丁及编译可行的错误补丁，或对指定候选补丁独立评分。运行须提供已登记的清单摘要和新的本地输出目录。隐藏用例在公开构建、格式、严格 Clippy 与回归检查之后注入评分树。零用例、编译未通过、超时和缺少命名用例回执均不能算作隐藏行为的通过。 [验收口径与复现命令](../../docs/tasks/engineering-acceptance/independent-holdout.md)

`replay_holdout_pair.py` 接通三种模型协议和三个冻结新任务的 B/C 配对。运行使用封存候选与本地 Native SSE Fake，核对作用域、预算、补丁和独立评分。 [配对入口和复现命令](../../docs/tasks/engineering-acceptance/README.md#冻结任务与独立评分)

`replay_holdout_recovery.py` 在冻结多文件任务上制造写入已经落盘、工具回执尚未持久化的真实进程中断。用同一 SQLite 账本检查对账、剩余修改、跨模型换窗、冲突停止和干净树独立验收。 [恢复与复现命令](../../docs/tasks/engineering-acceptance/README.md#冻结任务与独立评分)

`replay_c1_interrupted_repair.py` 在普通 CLI 已经写入、记录真实行为失败后终止进程，用同一 SQLite 账本续跑冻结 C1。覆盖源码版本恢复、外部修改导致旧证据失效和 SWE-bench 独立验收。 [恢复与复现命令](../../docs/tasks/engineering-acceptance/c1-interruption.md)

`replay_holdout_behavior.py` 用只读公开命名用例驱动修复，再在冻结源码上独立评分错误补丁和正确补丁。两臂的首次结束答复之前保持同样的任务、工具、预算及回复。 [公开行为验收的复现命令](../../docs/tasks/engineering-acceptance/README.md#冻结任务与独立评分)

`replay_h3_structure.py --resume-at-structure-failure` 在冻结重构 H3 的首个结构红测后耗尽当轮请求额度，再用同一账本恢复方案、重构并复验。 [结构修复续跑](../../docs/tasks/engineering-acceptance/h3-structure-resume.md)

`replay_structured_holdout.py` 将 H2 的结构化步骤、实际写入中断、窗口压力和公开行为修复接入同一账本。保留宽窗、同协议受压和跨协议恢复三个离线路径。 [结构化恢复的复现命令](../../docs/tasks/engineering-acceptance/README.md#冻结任务与独立评分)

`audit_holdout_delivery.py` 在评测结束后读取 H2 现有报告和账本，记录首笔落盘、首个命名行为通过、最终候选的验收，以及观察到的完成门缺口和修复。 [使用方式与归因口径](../../docs/tasks/engineering-acceptance/README.md#冻结任务与独立评分)

H4 接入现有独立裁判，覆盖一项尚未用于吉光调优的跨模块工程任务。私有清单、公开行为检查和独立评分分别保留校验值。 [封存与校准](../../docs/tasks/engineering-acceptance/README.md#冻结任务与独立评分)

`replay_h4_pair.py` 继承已封存 H2 配置的编译产物、模型接入和运行预算，使用 H4 独立材料。它把真实本地红测、五处参考修改、公开复验与独立评分串成完整的三模型离线配对。 [配对入口](../../docs/tasks/engineering-acceptance/README.md#冻结任务与独立评分)

`metered_h4.py` 根据 H4 六臂离线证据生成真实模型执行计划。生成和校验计划均在本机完成。实际执行核对获准摘要、已验收构建、冻结验收和用量预留，再串行运行。 [计量计划](../../docs/tasks/engineering-acceptance/h4-metered-plan.md)

H4 执行中断后，运行 `python3 -B evals/paired/metered_h4.py audit-ledger --output "$JG_H4_EXECUTION_DIR"` 查看逐笔用量、已结算费用估算和未结算预留。审计直接读取请求账本。 [中断审计与源码绑定](../../docs/tasks/engineering-acceptance/README.md#h4-真实配对边界)

H4 输出可以用 `report_h4.py --turns` 查看逐轮的模型窗口、运行时预留、代理转发正文前缀与供应商用量。报告适用于已有评测目录。 [逐轮核对与复现](../../docs/tasks/engineering-acceptance/h4-turn-audit.md)

`replay_recorded_phase_b.py` 将 B 阶段保留的实际供应商 SSE 回放给当前 Rust 探针。它复验近窗输入、原生回复解码和写后恢复，原始响应留在本机。 [回放与验收](../../docs/tasks/context-and-continuity/README.md#实际窗口与缓存结果)

## 真实模型配置

同模型两组各用一个完全相同的模型绑定、推理模式和累计上限。候选配置来自已有录制的运行账本。

| 模型 ID | 协议与端点 | 推理设置 | 凭证变量 |
| --- | --- | --- | --- |
| `gpt-6.2-sol` | OpenAI Responses `https://api.openai.com/v1/responses` | 使用相同 Responses 默认设置 | `OPENAI_API_KEY` |
| `deepseek-flash` | DeepSeek Messages `https://api.deepseek.com/anthropic/v1/messages` | 两组显式使用 `disabled` | `DEEPSEEK_API_KEY` |
| `glm-5.4` | 智谱兼容 Messages `https://open.bigmodel.cn/api/anthropic/v1/messages` | 两组显式使用 `disabled` | `GLM_API_KEY` |

真实模型执行须等待确认。当前记录的实际环境是冻结的 macOS 禁网沙箱，Linux 镜像复现尚待验证。
