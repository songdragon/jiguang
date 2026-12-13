# JG-0346 给存活的变异补测试

[任务索引](../README.md) · [JG-0345 变异测试](../JG-0345-mutation-testing/README.md) · [使用说明](../../project-workbench.md#给存活的变异补测试)

## 背景与原因

`impact` 会调用 `validate_argv`。把“空程序名或参数含 NUL 都要拒绝”改成“同时满足才拒绝”后，该测试仍然通过。上次需要开发者手工构造反例并另行登记测试。这次要让引擎根据实际漏检点提出一个反例，并判断它能否检出同一错误。现有工作树中 JG-0345 手写的独立回归测试保留。

## 目标与验收

- [x] 只接受来自当前快照和当前登记版本的存活编号。过期、未运行、无结论和已检出都不能开始补测。
- [x] 模型只提供结构化输入和预期，不能提交路径、源码补丁、命令或验收结论。保留现有测试内容和原登记命令。
- [x] 原版、同一变异和还原对照使用相同的新断言。要求原版和还原通过，变异版在新断言处失败。核对同文件插入引起的行号变化。
- [x] 无效输入和补测未检出时可以再提议，超预算、执行证据不全或计费回执缺失时停止。默认不写文件。只有显式授权和三次对照全部满足时写回，并保留原文件。
- [x] 在固定历史版本中补测，另跑正式检查，重新采集后从新快照独立做变异对照。

## 过程与取舍

[项目编排](../../../crates/jiguang-project/src/knowledge/discovery/coverage/mutation/strengthen.rs)先在工作树锁内复核原始采集、存活记录和具体变异。模型看到的是行为要求、设计决定、测试体、可用调用、相关夹具、变异上下文和失败诊断。每轮都从原测试重新生成一份候选，失败的断言不累加。模型可以返回空对象放弃。默认两轮，最多三轮。

[用例模板](../../../crates/jiguang-project/src/knowledge/discovery/coverage/mutation/replay.rs)先识别原测试中的调用，再用行证据里的名称和同文件夹具筛选。一个用例可以换函数参数，或创建一个新夹具，设置一个字段再调用无参方法。不会任意解读新 Rust 代码。名称匹配不等于 Rust 的类型解析，同名符号仍有歧义，无法编译时不采信。对于需要复杂状态准备、异步运行或新依赖的测试，应单独设计。

[隔离对照](../../../crates/jiguang-project/src/knowledge/discovery/coverage/mutation.rs)复用 JG-0345 的三次执行。若实现与测试同文件，先根据原始摘要和字节检查两处范围，再从文件末端向前应用。新断言写在独立行，三次都要有执行行命中，失败还要有唯一的 panic 位置。旧断言失败、夹具初始化出错、无法定位失败处或控制组不稳均不写回。插桩和源码位置只能判断本次执行，无法证明不存在偶发因素或其他漏洞。

[请求会话](../../../crates/jiguang-core/src/run/minimal/proposal.rs)共享引擎的模型配置、请求上限、总时限、用量和价格预留。无工具执行器，临时事件不会变成可恢复的普通编程任务。只有明确调用 `project strengthen` 才请求模型。`project discover`、`project mutate` 和 `project verify` 的执行授权不变。

## 验证与结果

2026-12-13，macOS arm64。临时克隆固定在 `12d9215`，登记 `.jiguang/project.json`。使用项目原有的 `impact` 精确测试和 `validate_argv` 第 1051 行，保持左侧表达式锚点第 1050 行，变异为逻辑或改逻辑与。

| 检查 | 原版 | 变异版 | 还原 | 结论 |
| --- | --- | --- | --- | --- |
| 历史测试 | 通过 | 通过 | 通过 | 存活 |
| 提议的补测，写回前 | 通过 | 新断言失败 | 通过 | 检出 |
| 写回后重新采集，独立复查 | 通过 | 失败 | 通过 | 再次检出 |

原快照 `e0d5a2270126`，变异编号 `6e893a074e8e7f2c0feb3e90`。Fake 只给出以下输入，测试代码由吉光生成。离线复现实验把这段 JSON 放在 Fake 脚本首个 `finish` 的 `message` 字符串里，执行 `project strengthen impact SITE_ID --attempts 1 --apply`。再次实验请从当前采集取得编号。

```json
{"call":"catalog","args":[],"fixture":{"field":"behaviors[0].argv","value":["","test"],"method":"validate"},"expect":"err"}
```

写回仅增加以下三行，位置为临时克隆的 `catalog::tests::impact_follows_dependencies_once_and_observes_directory_boundaries` 末尾。

```rust
let mut case = catalog();
case.behaviors[0].argv = vec!["".into(), "test".into()];
assert!(case.validate().is_err());
```

程序名为空、其他参数不含 NUL，恰好能区分两种条件。原文件备份逐字节匹配 Git 中的原版。`project history` 仍为空，原覆盖记录变为 `invalidated`。随后显式执行 `project verify impact --json`，`impact` 通过，另两项未运行。新快照 `810afcf74d87` 中，`validate_argv` 命中行从 6 增至 9。重新运行 `project coverage impact` 和 `project mutate impact --symbol validate_argv`，再用新编号 `8f5ed6aa047b7ad5efd28e2e` 运行相同位置和操作符的变异。新旧编号不可互换。旧编号和已检出的新编号再次发起补测都被拒绝。

同一新快照的 `project gate` 在只验证 `impact` 时为 `false`。再执行 `project verify all --json`，`task-contract`、`native-session` 和 `impact` 均有通过记录，门禁变为 `true`。

### 回归与边界

- [CLI 夹具](../../../crates/jiguang-cli/tests/discovery/mutation.rs)覆盖拒绝额外路径、原版误伤、先存活再检出、只读预览、显式写回、备份和旧证据失效。单元测试覆盖字段和字符串转义、重叠范围、错误归因、缺失行号和草稿事件隔离。
- `python3 -B evals/strengthen.py` 使用临时仓库和本机模拟 Messages 端点。测试位于实现之前。Flash 路径首次未检出，第二次请求携带存活诊断后检出。GLM 路径一次检出。3 次模拟回执合计 87 个计价最小单位。另 1 次模拟缺回执后保留预留，切换模型重试也被拦截。初始余额不足时请求数为零。
- `python3 -B evals/workbench.py` 保持原有两次正式检查和 5 次本机模拟请求。`python3 -B evals/discovery.py` 保持 31 条未映射路径中 24 条有建议、9 条选择器匹配、历史前两项命中 8/10，去掉测试变更加分后 6/10。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline --locked -- -D warnings` 和 `cargo test --workspace --offline --locked --no-fail-fast` 通过。1143 项通过，0 失败，2 项由中断场景以子进程执行。
- 中间一次全量回归里，白泽已有配置恢复测试在[写入模拟用户改动](../../../crates/baize-daemon/src/project_config_tests.rs#L122)时返回 `NotFound`。它在该次写入前没有断言应用配置的 HTTP 响应，未能确认目录缺失的原因。该用例单独复跑三次都通过，随后全量复跑也通过。本次没有改动白泽配置代码。
- 按 [JG-0016](../foundations/complexity-metric.md) 统计。CLI 登记入口把三条观察命令集中分派，复杂度从 JG-0345 的 15 降至 13。新增函数最高 9，补测编排为 6。未在 Linux 上复验。没有调用外部模型或产生费用。模拟响应只验证执行、反馈和费用控制，真实模型独立找出边界输入的能力尚未测量。
