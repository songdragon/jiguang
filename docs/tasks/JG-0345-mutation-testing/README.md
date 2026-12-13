# JG-0345 用变异测试核对行为保护范围

[任务索引](../README.md) · [单个测试的执行证据](../JG-0344-runtime-evidence/README.md)

## 背景与原因

JG-0344 中，登记的 `impact` 会经过另一个包的 `validate_argv`。需要区分实际调用和测试能发现的错误。希望用户从当前覆盖记录直接选一个判断条件试验，无需自己改代码、还原和查日志。

## 目标与验收

- [x] 只从当前快照、当前登记版本已通过的单测试行记录生成候选。预览和复查不运行构建脚本或测试。
- [x] 每次只执行一个明确选定的变异，使用同一登记命令的三个独立副本。原文件、正式回执、审批和门禁不变。
- [x] 区分检出、存活和无结论。拒绝过期、无测试、编译错误或超时造成的误判。
- [x] 用离线夹具和吉光的 `impact` 检查复现实例，检验发现页如何呈现结果。

## 过程与取舍

沿用覆盖率采集的 LLVM 工具、沙箱和精确测试匹配。在项目层依据语法节点和命中行生成候选，平台层只在刚生成的独立副本上应用一个绑定源摘要的编辑。无模型调用，无隐式批量试验。

### 选择单个候选

[语法分析](../../../crates/jiguang-project/src/knowledge/discovery/coverage/mutation/sites.rs)根据 `syn` 生成条件取反、逻辑与和或的互换、相等和不等的互换、大小比较的边界变异。跳过测试、不可唯一定位的函数、没有命中行的表达式、嵌套声明和模式绑定条件。每次只修改一个语法范围。以多行逻辑判断为例，`line` 是操作符位置，`anchor` 是左侧表达式的起始行。行命中不能证明每个短路分支都实际执行。候选 ID 绑定覆盖记录摘要、源码路径、字节位置及修改前后文本。旧记录缺少精确行号时需要重新采集。

[试验入口](../../../crates/jiguang-project/src/knowledge/discovery/coverage/mutation.rs)在工作树锁内重建候选，拒绝未登记命令或失效编号。[平台执行器](../../../crates/jiguang-platform/src/tools/isolated/coverage.rs)在新的沙箱输入副本中检查文件摘要和待替换字节，完成改动后才启动测试。每组独立编译，最多三次，分别沿用登记超时。测试目标必须唯一，三次都必须有测试本身和表达式对应行的命中，且编译目标与采集记录一致。异常时停止，缺少完整对照不能算检出。工作树改变时丢弃整次判定。

最新判定按检查 ID 存入本地 `mutations-v1/`，每个变异点保留一次结果。过期快照和变更后的覆盖记录不在当前建议里复用。恢复同一份快照后可复查仍匹配的证据。`discover` 和 `review` 只读取同快照关联，存活时提示核对输入和断言。正式验收数据独立。具体命令见[操作说明](../../project-workbench.md#这个测试能发现一次具体错误吗)。

## 验证与结果

### 原有测试能发现什么

2026-12-13 在 macOS arm64 的两个独立临时克隆中测试。第一份固定到 `12d9215`，候选指纹前缀 `e0d5a2270126`，登记原项目样例。第二份在相同提交上仅增加 [11 行登记参数回归测试](../../../crates/jiguang-project/src/catalog.rs)，指纹前缀 `6668f5937367`，独立登记 `catalog::tests::registration_rejects_an_empty_program_or_a_nul_argument`。两份克隆的 `validate_argv` 实现相同。新检查只在临时数据目录中登记，仓库样例没有新增自动执行授权。

| 指定测试 | 单一变异 | 原版 | 变异版 | 还原对照 | 判定 |
| --- | --- | --- | --- | --- | --- |
| `impact` | 将逻辑或改为逻辑与 | 通过 | 通过 | 通过 | 存活 |
| `impact` | 整个拒绝条件取反 | 通过 | 失败 | 通过 | 检出 |
| 新增的 `registration` | 将逻辑或改为逻辑与 | 通过 | 失败 | 通过 | 检出 |

原来的 `impact` 检查构造合法命令并验证依赖传播。程序名合法且参数不含 NUL 时，两种逻辑都允许执行。它能发现合法命令被通通拒绝，却发现不了单个非法条件被放过。原测试触达 6 行，新测试触达 9 行，额外进入拒绝分支。新测试包含合法空参数、空程序名、仅参数含 NUL 三种输入。表中只能归因到指定测试与指定变异，不能断言仓库中的其他测试也会漏检。存活还可能来自等价变异或行内短路。

### 反例与复现

[CLI 隔离测试](../../../crates/jiguang-cli/tests/discovery/mutation.rs)对同一函数选择三个点，分别得到存活、检出和构建脚本拒绝编译后的无结论。另覆盖未登记、过期、未命中函数、重复读取、修改源码后停用旧证据，以及正式历史和门禁不变。单元验证覆盖三阶段的 27 种结果组合、跨行和 Unicode 字节范围、拒绝越界路径、软链接和摘要不匹配。

### 最终离线验收

- `cargo build --release --locked --offline -p jiguang-cli` 后用 Release 构建重跑上表三个对照，共 9 次独立测试执行。复查两份临时克隆的 `project gate`、`project history` 和 `project coverage <id> --show`，前后输出一致。`project discover --path crates/jiguang-platform/src/tools.rs --production-only` 在两份仓库中分别返回 2 条和 1 条变异判定，状态与表中一致。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline --locked -- -D warnings` 通过。`cargo test --workspace --locked --offline --no-fail-fast` 通过 1136 项，0 失败。两项忽略用例由中断测试以子进程执行。
- `python3 -B evals/discovery.py` 保持无采集记录时的已有基线。31 个未映射路径中 24 个有建议，9 个测试选择器匹配，历史十例默认找回 8 个，去掉测试变更加分后找回 6 个。`python3 -B evals/workbench.py` 使用本机模拟端点，5 次模拟请求，缺回执后重启未新增请求，外部请求 0 次。
- 按 [JG-0016](../foundations/complexity-metric.md) 的显式分支口径，变异模块最高为 9，`mutate` 为 6。CLI 的 `registered` 为 15，保留按子命令分派的集中入口。平台仅在 macOS 实测，本轮没有验证 Linux。未测试自定义 Cargo 运行器及多进程采集。
