# JG-0344 用单个测试的实际执行记录改进推荐

[任务索引](../README.md) · [静态关联基线](../JG-0343-behavior-discovery/README.md)

## 背景与原因

JG-0343 的十个历史样本去掉测试变更加分后只找回六个。函数指针、特征对象和多层调用容易漏掉，通用词又容易产生误报。希望开发者明确选择一次测试后，吉光记住那次运行触达的实现，在之后的变更里给出可以核对的建议。

## 目标与验收

- [x] 限定已登记、能唯一解析的 Cargo 精确测试，复用工作树锁、隔离副本、取消和超时。发现与查看不执行代码。
- [x] 在静态线索不足的项目上用真实 LLVM 插桩定位实际执行的函数，排除未调用的同文件函数和构建脚本。
- [x] 重启可查。快照变化后降级为历史，断言或命令变化后停用。失败回执可追查，观察不能改变正式验收结果。
- [x] 用吉光自己的登记测试验证，再回放 JG-0343 的无观测基线。

## 过程与取舍

插桩需要改变编译选项，可能增加编译时间或影响运行。因此用独立的本地命令显式选择，普通验收保持原环境，不隐式重跑。只记录测试进程的执行线索，无法证明其断言验证了每个触达的函数。继续由原有 verify 和 gate 判断交付。

## 验证与结果

### 吉光仓库的实测

在 macOS arm64、Rust 1.95.0 和对应 LLVM 工具上，使用 `cargo build --release --locked --offline -p jiguang-cli` 生成的本机构建。在两个独立的本机数据目录中使用同一份 `12d9215` 临时克隆，登记原始 `.jiguang/project.json`。一个目录没有采集记录，另一个逐个执行 `project coverage <id>`。每次都用新进程运行 `--show`，结果与原输出一致。

| 检查 | 测试结果 | 可归属的实现函数 | 发现 |
| --- | --- | ---: | --- |
| `native-session` | 通过 | 0 | 测试构造会话并验证序列化往返，没有映射到手写的实现函数。空结果保留 |
| `task-contract` | 通过 | 2 | `Task::validate`、`AcceptanceCriterion::cargo_test_name` |
| `impact` | 通过 | 7 | `Catalog::impact`、`Catalog::select`、`Catalog::validate`、`Behavior::validate`、`valid_id`、`validate_path` 和跨包的 `validate_argv` |

**有无记录的对照。** 在同一份临时克隆中只改 `crates/jiguang-platform/src/tools.rs` 中 `validate_argv` 的错误提示文字。两边都执行 `project discover --path crates/jiguang-platform/src/tools.rs --production-only`。两边都只识别到这个函数变化。无记录时返回 0 条建议，带记录时找回 1 条跨包测试 `catalog::tests::impact_follows_dependencies_once_and_observes_directory_boundaries`，标注 `historical`、`implementation_changed=true`。这条测试曾经过参数校验，无法据此认定它会发现错误提示文字的变化。对照结束后还原临时文件。

**交付边界。** 三次插桩前后 `project gate` 均退出 1，输出逐字节相同。三条状态均为 `unchecked`，`project history` 为空。随后显式执行 `project verify native-session --json`，仅对应条目变成 `passed`，记录序号为 1。其他两条仍为 `unchecked`。

### 工程回归和已知限制

- [命令行回归](../../../crates/jiguang-cli/tests/discovery.rs)用一条跨四层函数的精确集成测试复现静态漏项。插桩后定位到末端函数，排除同文件未调用的函数。当前实现变化时降为历史，失败执行单独标注，原有失败序号仍能找回。修改断言后旧证据失效。未登记、选择整个套件、读取缺失记录都不能启动检查。
- [平台回归](../../../crates/jiguang-platform/src/tools/isolated/coverage.rs)涵盖零测试、错名、混合输出、外部路径、多个程序、缺失或多份计数文件、软链接和不完整报告。[项目回归](../../../crates/jiguang-project/src/knowledge/discovery/coverage.rs)排除同一行多个函数、测试辅助函数和未命中的实现。
- 隔离命令在独立输出目录构建。测试进程通过 Cargo 运行器获得按进程划分的 LLVM 数据路径。构建脚本不写入这份记录。多份数据拒绝合并。实测较大项目的 LCOV 文本包含大量零计数，超过了普通日志的 256 KiB。只给 LLVM 行报告分配独立的 16 MiB 上限，超限丢弃，不改其他命令的捕获上限。沿用原行为的超时和工作树锁。
- 每项仅保留最后一份完整记录。没有后台采集、自动插桩重跑或外部模型调用。默认运行器、宿主平台和标准 Cargo 输出是当前支持范围，使用定制运行器、宏生成代码、复杂条件、子进程或非标准目标目录时可能无法归属。Linux 隔离路径未实机验证。没有将行触达率解释为断言质量或分支覆盖率。
- 按 [JG-0016](../foundations/complexity-metric.md) 的计数口径复核修改的主要入口。抽取 CLI 报告生成和候选历史匹配后，`registered` 从本轮中间版本的 16 收敛到 14，`recommend` 从 15 收敛到 10。`registered` 保留按子命令分派的结构，采集与展示逻辑独立。

### 最终检查

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline --locked -- -D warnings` 通过。`cargo test --workspace --offline --locked --no-fail-fast` 通过 1130 项，失败 0 项。两项忽略用例由中断测试以子进程运行。
- `python3 -B evals/workbench.py` 通过。模拟 5 次请求，两个回合通过验证，一次缺回执，重启后没有追加请求，外部请求为零。
- `python3 -B evals/discovery.py` 在没有采集记录的独立克隆中保持 JG-0343 的结果。31 个未映射路径中 24 个有建议，9 个测试选择器匹配，四条重点关联均进入前两名。历史十例默认找回 8 个，去掉测试变更加分后找回 6 个。此对照仅检验静态推荐是否退化，未对全部十例采集 LLVM 数据，不能推导总体命中率提升。
- 与编译和全量测试并行时，冻结样本发现冷读 14.61 秒、热读 2.14 秒。其余任务结束后，在新临时克隆和新数据目录单独测量相同基准，冷读 3.82 秒、热读 1.80 秒，两份输出一致。以上为本机单次观测。
