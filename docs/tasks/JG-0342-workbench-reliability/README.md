# JG-0342 工作台执行与交付可靠性

[任务索引](../README.md) · [工作台指南](../../project-workbench.md) · [架构](../../architecture.md)

## 背景与原因

评审 [JG-0341](../JG-0341-project-intelligence/README.md) 的合并版本 `a93eaae` 时，发现从另一个仓库调用工作台可能选错项目，失败回合仍可返回进程成功。一个更隐蔽的风险是旧代码本来就能通过检查，实际修改却被拒绝。用户需要区分回合结束、行为检查通过、具备审阅条件三种结论。

## 目标与验收

- [x] 服务从仓库 A 启动，从仓库 B 省略 `--path` 发起请求，只能修改 B。服务拒绝相对路径，客户端拒绝错配的项目回执。
- [x] 写入失败或冲突后，旧代码通过检查、空改动或单独复验均不能消除失败。原任务修正并通过新快照验收后可交付。
- [x] 恢复工作台任务时同时遵守历史上限和当前授权，不因命令行覆盖或续跑重置累计用量。
- [x] `ask` 保留结构化回执，进程退出码区分完成、失败、取消和未确认。
- [x] 工作树持有者仍互斥，所有者结束时即使文件描述符被复制，也能及时释放锁。
- [x] 分离循环调度、模型结算、工具执行及候选请求的裁剪决策，核对原有完成、中断与恢复路径。
- [x] `impact`、`verify`、`review`、`gate` 支持同一显式基准提交，包含改名双方和本地变化。

## 过程与取舍

1. 客户端解析目录并核对服务返回的根目录，确认后才建会话。服务只接受绝对目录。回合状态决定退出码，项目门禁独立读取快照和证据。
2. 在原任务版本内按历史倒序检查源码修改。已观察目标需同路径的后续实际写入。没有可靠路径时仍需一次有效修改，允许修正原先拼错的路径。项目按登记版本及任务 ID 持久化未修复记录。纯收尾请求不提供工具，对越出该请求范围的调用保留诊断并标为跳过，避免重新开启修改。
3. 恢复前核对登记、任务、模型和执行策略，取各项授权的交集。工作台 `evt_` 任务每次恢复仅允许一个 Run，可在内部连续请求模型。独立 CLI 原有多 Run 选项保持不变。缺回执仍保留金额预留。
4. 使用 `WorktreeGuard` 在作用域结束时显式释放系统锁。未引入抢锁或自动重试。基准提交固定到完整 SHA，按基准到索引、索引到工作树、未忽略的新文件求并集。基准影响检查选择和覆盖范围，不放宽门禁对所有登记项的要求。
5. [主循环](../../../crates/jiguang-core/src/run/driver.rs) 只持有本次 Run 状态，恢复仍使用事件账本。[候选请求](../../../crates/jiguang-core/src/run/request/candidate.rs) 按证据选择、消息组装、最终编码计量、调整或停止分工。拆分后调试构建在服务线程出现栈溢出，将结算及后续执行的异步状态放到堆上，重新验证会话交接与完整工作区。

按 [JG-0016 口径](../foundations/complexity-metric.md#验证与结果) 对照基线。两个入口 `drive` 由 220 降至 9，`prepare_candidate` 由 268 降至 3。计入拆出的所有函数，两个范围合计显式决策点从 486 变为 467。9 个新文件共 87 个生产函数，14 个在 11–15 之间，最高为集中分派请求模式的 `render`（15）。主要收益是分离职责，分支总量只减少了 19 个。相邻的 `prepare_cli_contract_reply`、`RequestMode::reduce` 和 `minimum_output` 仍是独立评审对象。

## 验证与结果

2026-12-12，macOS arm64。回归使用临时仓库、Fake 和回环协议端点。另在吉光仓库使用独立临时数据目录执行本地检查。

| 核对项 | 观察结果 |
| --- | --- |
| 相对路径 | 新增测试先观察到旧服务返回 200，修复后返回 400。双仓库运行只修改客户端仓库。 |
| 写入被拒 | `a_registered_pass_does_not_erase_a_refused_edit` 先复现旧版退出 0。拒绝写入后 `grep ^valid` 仍通过，修复后任务与门禁均阻止交付。单独复验仍阻止，恢复原任务修正并复验后放行。 |
| 授权与退出 | 回合失败保留 JSON 且退出 1。授权从 8 步降至 1 步，恢复指定 100 步，实际只走 1 步，未执行第二步写入。 |
| 锁和基准 | 持有复制描述符的回归通过。工作树集成测试每组 5 项，连续并行运行 10 组通过。提交改名后默认门禁通过，用 `HEAD~1` 检出未覆盖旧路径并退出 1，无效基准退出 2。 |
| 工作台 | 同会话模拟 Flash 和 GLM，共 5 次本机请求、2 次复验、1 次缺用量回执。重启后新增请求 0，外部请求 0。 |
| Release | 正常 demo 为 Completed，提前结束为 Blocked。固定 20 题独立验收通过 20，报告完成 20，误报 0，中断恢复 4/4。 |
| 全工作区 | 格式检查、Clippy 严格模式通过。1,113 项通过，0 失败。2 个故障注入子进程入口按原设计标记为忽略。 |

补记本段前，在本仓库临时登记 `.jiguang/project.json`，运行 Release 的 `project verify all --base a93eaae`，三项示例检查均通过。`project review` 和 `project gate` 指定相同基准，前者报告 `partial`，后者退出 1。39 个变化路径有 31 个未映射。示例只覆盖三项行为，本次未扩大登记范围。该负对照说明即使登记项全部通过，也不能推断整个改动已被检查覆盖。修改文档后快照会变化，重验需重新生成回执。

从仓库根目录复现。工作台脚本默认使用 Debug 产物，本次另将其 `BINARY` 指向同一份 Release 产物确认结果。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
cargo test --workspace --locked --offline --no-fail-fast
cargo build --workspace --locked --offline
python3 -B evals/workbench.py
cargo build --release -p jiguang-cli --offline --locked
target/release/jiguang demo --provider fake
target/release/jiguang demo --provider fake --early-stop  # 预期退出 1
python3 -B evals/run.py --binary target/release/jiguang --out "$(mktemp)"
```

本次未访问付费模型，未在 Linux 复跑。测试覆盖本地执行链，不能据此估计真实模型的编码成功率。未修复记录由新版本执行时写入，不回填全部历史。仍需审查登记的检查是否真正覆盖目标行为。
