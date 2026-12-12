# JG-0341 项目知识、同会话执行和复验

[任务索引](../README.md) · [使用指南](../../project-workbench.md) · [架构](../../architecture.md) · [上次合并](../JG-0340-project-workbench/README.md)

## 背景与原因

只用 Codex 也需要从一处代码改动找到历史意图和容易漏掉的入口，并在次日确认还剩什么。JG-0340 已能独立登记和验证行为，但新项目缺少线索，切换到内置循环要离开主会话。门禁也需要把执行者的结束信号、当前检查和工程覆盖分开。

## 目标与验收

- [x] 不登记、不调用模型即可查源码、测试、显式文档引用和提交记录。建议的测试不得自动获得执行权。
- [x] 同一会话支持原生和内置执行者往返。保留独立原生引用，重启后可确认最近检查和当前快照。
- [x] 每个内置 API 请求先持久化预留，收到用量才结算。余额不足、缺用量、切换模型和服务重启都有离线对照。
- [x] 可读出下一步、只补跑未通过项、生成本地 CI 退出码。未映射修改、过期证据和未决写入不能自动放行。
- [x] 复现拒绝写入后通用检查误报完成。旧脚本不得再误报，按当前协议走原有 20 题，保持独立断言与 4 个故障位置。
- [ ] 原冻结 C2 的双轨迹完整续作与独立评分缺少原始清单。真实厂商三条接力路线尚未试点。Linux 沙箱尚未真机验收。

## 过程与取舍

### 日常使用

[本地索引](../../../crates/jiguang-project/src/knowledge.rs)按文件摘要复用 Rust 语法、Cargo 依赖和 Markdown 引用。反向遍历遇到歧义停止，并列出不完整项。按可见的包依赖排除无关包同名调用。`trace`、`impact`、`suggest` 提供证据和登记草案。`changed` 和门禁只认维护者明确登记的行为。解析只产生候选关系，无法保证覆盖动态派发、宏或业务语义。

[执行协调](../../../crates/baize-daemon/src/engineering.rs)在项目锁内冻结选择，复用既有白泽主会话和原生送达逻辑。组合二进制注入[吉光运行入口](../../../crates/jiguang-cli/src/commands.rs)，用一次派发的精确回合 ID 绑定内置任务。保持原 CLI 可独立使用。服务默认占用本机 7879 与私有目录，独立白泽继续使用原目录与 7878，不自动并库。

内置执行者需显式授权并选择。切换工作台引擎配置只影响后续派发，旧任务精确恢复会再次校验授权。`workbench ask` 和直接调用 daemon 时，内置时限由引擎配置决定，显式指定较短时限仍生效。原生执行者继续沿用默认 120 秒。TUI 里用 `/project` 刷新实际状态，避免把历史检查当作当前工作树的证明。

### 验收与费用

[检查记录](../../../crates/jiguang-project/src/verify.rs)绑定登记版本、快照、命令和任务来源。内置任务必须产生本轮通过回执。原生回合经预先授权后才启动隔离复验。`project review` 和 `gate` 在读取时检查工作树锁和指纹。差异统一标为归属待核对，保留先前已有修改。`verify --pending` 跳过当前相同候选已通过项。

[费用账本](../../../crates/jiguang-platform/src/storage/billing.rs)与运行事件共用 SQLite 事务，按工作树和币种累计。采用用户登记的平价费率和保守预留，无法代替厂商账单。启用计费的引擎在缺少用量时保留预留，并在执行回复工具前停止。手工按准确请求对账时，重复提交同金额不重复记账。原生订阅与独立启动的新任务没有纳入统一现金上限。

### 从旧评估发现的误报

六个单文件任务和一个跨文件任务都尝试用旧 `write_file` 覆盖已有空文件。自适应工具集拒绝该操作后，空模块仍可通过 Python 编译。另两道恢复题直接提交源码摘要，尚未读文件就触发 `unknown_read_receipt`。

现在 `apply_patch` 只对已读、摘要一致、实际长度为零的文件接受单条空原文插入。非空文件仍检查唯一原文，创建新文件仍用创建语义。[完成判定](../../../crates/jiguang-core/src/completion.rs)在自适应任务只有通用检查时核对未修复写入，记录失败后给出纠正机会。对已读文件的拒绝不能靠修改无关文件抵消。经明确登记的行为测试继续按其实际证据判定。测试质量仍由登记者负责。

[评估驱动](../../../evals/run.py)在注入中断前取得读取回执。尚未开始的写入恢复时重新读文件，已经落盘的写入只对账。保留[原始题目和独立断言](../../../evals/tasks/cases.py)，未改题、调低评分或放宽写入权限。

## 验证与结果

2026-12-12 在 macOS 使用当前工作副本离线验证。基线提交 `f0772d9`，工作树包含之前未提交的改动。所有模型回复使用本地替身，无厂商请求或实际费用。

| 验证 | 结果 |
| --- | --- |
| `cargo build --workspace --offline --locked` | 通过 |
| `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline --locked -- -D warnings` | 通过 |
| `cargo test --workspace --locked --offline --no-fail-fast` | 1,105 通过，0 失败。另有 2 个故障注入子进程入口由父测试启动 |
| `jiguang demo --provider fake`、`jiguang demo --early-stop` | Completed、Blocked |
| [同会话往返](../../../crates/jiguang-cli/src/workbench_tests.rs) | 模拟 Codex → 内置 Fake → 模拟 Codex，重建服务后再交回内置 Fake。原生引用和上下文延续，重启读取不新增检查，补写入口后只验一次 |
| [独立进程测试](../../../evals/workbench.py) | `python3 -B evals/workbench.py`。同一主会话模拟 Flash → GLM，每个绑定 2 次本机 Messages 请求。各完成 1 次隔离检查。共结算 116 个模拟计价单位。低余额发出 0 次，第 5 次请求故意断流，换模型且重启后新增请求为 0 |
| [工程发现](../../../crates/jiguang-cli/tests/knowledge.rs) 与 [复验](../../../crates/jiguang-cli/tests/project.rs) | 忽略文件与跨包同名反例通过。外部修复后重新验证，恢复后复用通过证据。未映射路径阻止门禁 |
| [工作树](../../../crates/jiguang-project/tests/worktree.rs) 与 [收尾反例](../../../crates/jiguang-cli/tests/completion_contract.rs) | 独占、失联、过期、缺入口、空测试、无效写入、局部修复与复验通过 |

| 固定题对照 | 独立通过 | 自报完成 | 误报完成 | 恢复 |
| --- | ---: | ---: | ---: | ---: |
| 本轮修复前，原驱动 | 11/20 | 18 | 7 | 2/4 |
| 修复后，仍用 `f0772d9:evals/run.py` 负对照 | 11/20 | 11 | 0 | 2/4 |
| 修复后，`python3 -B evals/run.py` | 20/20 | 20 | 0 | 4/4 |

第一、二行隔离了完成判断的变化。第三行还修正了 Fake 使用工具的方式。这组结果衡量执行和恢复，不能据此估计真实模型的解题成功率。

### 在吉光上复验

在仓库根目录把 `JIGUANG_DATA_DIR` 指向工作树外的临时目录。依次执行 `project register .jiguang/project.json`、`project index`、`project verify all --json`、`project review`、`project verify --pending --json`、`project gate`。核对登记的三项行为和检查序号。样例只覆盖部分目录，存在未映射改动时门禁必须阻断。不要为放行扩大登记路径。

本机实测索引扫描 361 个文件，识别 4,385 个 Rust 符号和 1,123 个测试标记。`trace requires_solution_workflow` 定位到 `crates/jiguang-core/src/run/solution.rs`。针对 `task.rs` 给出 213 个候选测试，数量说明关联范围仍较宽，需筛选后再登记。

登记版本 1 的 `task-contract`、`native-session`、`impact` 全部在同一快照通过。再执行 `--pending` 后检查序号不变。`review` 显示 `partial`，`gate` 返回 1。工作树另有 274 条路径未映射，包括合并前积累的修改。该数值不能解释为本次新增文件数。独立临时仓库的正例门禁已通过。

### 未闭合项

- [C2 逐轮证据](../JG-0339-long-run-loop/evidence/task-memory-live.json)中的 Flash 33 对、GLM 31 对请求与响应均与本机归档 SHA-256 一致。原 `/private/tmp/jg0226-c-standard/jg0228-frozen-comparison.json` 不在指定位置。[原裁判入口](../../../evals/paired/phase_c_solution.py)要求精确清单摘要 `7ec7196ae24fc0ff3140f7f191b71c233457e10828129fb62a5015dfe1fa171e`。未替换清单，也未将历史评分计为本次成绩。
- 真正的厂商会话、计费、原生桌面能力和 Linux 隔离尚未完成现场验证。Linux 本次只检查 bwrap 参数构造，缺少隔离能力时阻断。尚无跨主机证明、全自动归因或图形桌面客户端。
