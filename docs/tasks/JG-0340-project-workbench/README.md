# JG-0340 吉光项目工作台与白泽融合

[任务索引](../README.md) · [使用指南](../../project-workbench.md) · [架构](../../architecture.md) · [项目样例](../../../.jiguang/project.json)

## 背景与原因

即使只用 Codex，开发者也需要在改动前了解设计依据，在修改后发现漏验和回归。此前 [C2 实测](../JG-0339-long-run-loop/live-c2.md) 的核心库变更通过了部分检查，真实入口仍有缺失。工程状态需要独立于会话退出码。保留既有循环、原生执行器与历史证据。

## 目标与验收

- [x] 同一 Rust workspace 提供项目检查、原生工作台和内置编程循环。白泽原仓库不受影响。
- [x] 对文件路径反查目标和设计依据，跟随反向依赖找到下游检查，列出未映射改动。
- [x] 重启后可读取定义和历史。失去原生回执时按准确回合核对，同一受管工作树不得并发接管。
- [x] 原生请求成功而入口检查失败时保留两种状态。手工改文件后回执过期，重新运行才获得当前证据。
- [x] 项目纯本地复验与内置 Fake 共享证据，规则变化、环境受阻与测试失败分别处理。

## 过程与取舍

白泽源自 `083523aa9ba8252a4a48939e28d2c4f3cb3dcc22` 的九个 crate，保留 [MIT 声明](../../../LICENSE-Baize)。吉光工作副本基于 `f0772d9`，已有未提交的 JG-0339 等修改。本次没有清空工作区、改变远程仓库或重写旧账本。

保留外部原生执行能力，将白泽 CLI 拆成可调用的库和兼容二进制。新增 `jiguang-project`，目录匹配与传递影响、SQLite 历史、快照判定、隔离复验分别维护。先让用户审阅并登记最小行为定义，不从对话自动提取永久要求。通过 `/work` 或 `run --project` 使用同一套工程依据。原生端在回合完成后按授权复验，内置端消费本次调用的实际工具回执。双方共享行为记录，保持独立会话。

历史比较仅限同一登记版本最后两次观测。环境、外部工具及测试质量仍需维护者判断。测试过程中发现缺失的宿主命令会导致误报，已把沙箱启动错误与超时区分为受阻。工作台的 deny 策略禁止自动检查。

## 验证与结果

2026-12-12 在 macOS 上离线执行。未使用任何付费模型，未在实际用户会话中调度外部 Agent。

| 检查 | 结果 |
| --- | --- |
| `cargo build --workspace --locked --offline` | 通过，生成 jiguang 和兼容的 baize |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | 通过 |
| `cargo test --workspace --locked --offline --no-fail-fast` | 1091 通过，0 失败，2 个由父测试启动的子进程入口按设计忽略 |
| `jiguang demo --provider fake` 与 `jiguang demo --early-stop` | 前者 Completed，后者 Blocked |
| [原生会话测试](../../../crates/baize-daemon/src/tests.rs) | 通过真实 HTTP 路由、记录式执行器和隔离命令验证预览、未登记目标、失败、过期、复验、重复接管和 deny |
| [CLI 对照](../../../crates/jiguang-cli/tests/project.rs) | 本地失败后修正工作树，Fake 独立验证同一目标并在项目视图中恢复为通过 |
| [工作树回归](../../../crates/jiguang-project/tests/worktree.rs) | 断点、跨进程标记、历史版本、空缺入口、受阻、超时及路径归属通过 |

### 在吉光上复现

在仓库根目录使用临时数据目录，将下面的 `$STATE` 指向工作区以外的空目录。运行期间不要更改候选代码或索引。

```sh
target/debug/jiguang --data-dir "$STATE" project register .jiguang/project.json
target/debug/jiguang --data-dir "$STATE" project impact crates/jiguang-core/src/task.rs
target/debug/jiguang --data-dir "$STATE" project verify all --json
target/debug/jiguang --data-dir "$STATE" today
```

实际从 task-contract 传播至 impact。最终代码候选的 Git 工作树指纹为 `f34614298b9b723a92a372b943becf35cfbbc24f92247af6066b4b6b67bbead6`，取自追加本段验收摘要之前。完整回归以上表为准。

本机隔离复验 task-contract、native-session、impact 均通过。三份检查的输入、副本与结束指纹一致，均匹配登记的 Cargo 测试全名。`today` 重新加载结果时仍提示另有 260 个未映射路径，含运行前已有的未提交内容。该数字描述当时工作树的覆盖范围，不能归为本次新增文件数。测试只在临时私有库登记，没有更改用户默认授权。

### 保留边界

未实测新产品的真实厂商调用、跨执行器端到端交付率和实际节省的人工时间。未建立全自动符号图、CI 归因或跨平台沙箱。登录、权限、模型费用和凭据来源仍由各自入口管理。未验证覆盖全部旧任务和真实桌面应用。
