# JG-0001 P0-1 最小 agent loop

[任务索引](../README.md)

## 背景与原因

用户此前使用 coding agent 时，遇到代码做到一半就结束、结果质量难以确认的问题。同时希望走读一条足够小的 harness 循环，理解模型、工具和完成判定如何配合。P0-1 因此优先验证一件事：模型声称做完时，吉光能根据工具观测判断验收是否通过。

两条脚本使用同一个修复任务，把年龄判断从 `age > 18` 改为 `age >= 18`。两条脚本最终给出同一句完成说明，区别在于正常路径会执行 `verify-boundary`。用固定脚本可以复现同一组决策，观察完成规则本身的表现。

## 目标与验收

- [x] 通过 CLI 跑通模型请求、工具执行、结果回填。测试核对下一轮收到的工具调用及结果。
- [x] 修改后验证通过，输出 `Completed`，退出码为 `0`。
- [x] 提前结束且缺少验收证据，输出 `Blocked` 和 `verify-boundary`，退出码为 `1`。
- [x] 旧验证失效、验证失败和预算耗尽有离线回归覆盖。

## 过程与取舍

1. **从 Cargo 框架接入最小循环。** 核心定义 `ModelAdapter`、`ToolExecutor` 和一次模型轮次的结果。平台提供队列式 Fake Provider 与内存文件工具，CLI 用同一入口装配两条脚本。每轮最多执行一次工具，`ToolExchange` 保存调用和结果，供下一轮使用。
2. **把模型停止和任务完成分开。** 初版在 `EndTurn` 后检查工具历史。每次尝试写入都会使之前的证据失效，最近的验证结果决定验收。初版以源码文本比较作为可重复的验证工具。
3. **后续扩展到真实工作区。** 重构把内存文件换成临时 Git 仓库中的实际文件，把文本比较交给用户预设的 `cmp` 命令。工具执行前提交 `ToolStarted`，执行后提交 `ToolFinished`；`Ledger` 从事件更新工具历史。这样回填下一轮的记录也可以从 SQLite 重放。
4. **在现版按快照核对证据并允许补齐。** 验证通过需同时满足命令成功退出和验证前后快照一致。模型返回 `Finish` 后，核心要求证据匹配当前快照。缺项时最多给两次补齐机会，因此提前结束 demo 比初版多两次模型请求。

当前代码入口见 [CLI 脚本](../../../crates/jiguang-cli/src/commands.rs)、
[运行循环](../../../crates/jiguang-core/src/run.rs)、
[事件回放](../../../crates/jiguang-core/src/event.rs) 和
[完成判定](../../../crates/jiguang-core/src/completion.rs)。

## 验证与结果

初版验收时实跑了两条 demo，8 个 Rust 测试通过，格式和 Clippy 检查通过。补录时复跑了当前工作区版本，两代结果如下。

| 版本 | 正常路径 | 提前结束路径 |
| --- | --- | --- |
| 初版内存工具 | `Completed`，4 次模型请求，3 次工具调用，退出 0 | `Blocked`，3 次模型请求，2 次工具调用，缺 `verify-boundary`，退出 1 |
| 当前 Git 工具与事件记录 | `Completed`，4 次模型请求，3 次工具调用，退出 0 | `Blocked`，5 次模型请求，2 次工具调用，缺 `verify-boundary`，退出 1 |

复核使用临时构建目录。以下是从仓库根目录使用默认构建目录复跑的命令。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo build -p jiguang-cli --locked --offline
target/debug/jiguang demo
target/debug/jiguang demo --early-stop
python3 evals/run.py
```

复核得到 13 个 Rust 测试通过。20 个离线评估全部通过独立验收且报告完成，误报完成 0 个，4 个中断用例均恢复通过。评估使用 Fake Provider。参见 [Rust 回归测试](../../../crates/jiguang-core/tests/completion_flow.rs)、[CLI 回归测试](../../../crates/jiguang-cli/tests/smoke.rs) 和 [仓库内离线基线](../../../evals/baseline.json)。

本任务记录最小循环最初的离线验收。用户随后明确 P0-1 应提供 Fake、OpenAI 和 DeepSeek 三种实现，模型接入及对应验证记录见 [JG-0006](../JG-0006-p0-1-model-providers/README.md)。其他 review 问题见 [任务索引](../README.md)。
