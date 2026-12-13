# 吉光 · Jiguang

吉光是一个本地优先的软件工程工作台。项目持续保存目标、行为、设计依据、代码范围与检查历史。可以只用 Codex，也可以在白泽原生工作台切换执行者，或直接运行吉光的多模型循环。两条路径都能使用同一份项目行为定义。

[项目工作台与命令](docs/project-workbench.md) · [产品愿景](docs/vision.md) · [技术架构](docs/architecture.md) · [当前验收](docs/tasks/JG-0349-natural-language-contracts/README.md)

## 从这个仓库开始

```sh
cargo build --locked
# 直接查看本地工程线索，无须登记或调用模型
target/debug/jiguang today
target/debug/jiguang project discover --summary
target/debug/jiguang project trace requires_solution_workflow
target/debug/jiguang project suggest crates/jiguang-core/src/task.rs

# 登记前先审阅 .jiguang/project.json。登记不会执行命令
target/debug/jiguang project register .jiguang/project.json
target/debug/jiguang today
target/debug/jiguang project why crates/jiguang-core/src/task.rs
target/debug/jiguang project brief impact
# macOS 上隔离执行已登记测试，无需模型或 API Key
target/debug/jiguang project verify impact
target/debug/jiguang project review
# 终端工作台。输入 /project 查看状态，Tab 切换执行者
target/debug/jiguang workbench
```

`project register` 只复制用户指定的定义。新克隆的项目不会自动获得执行权限。示例只映射三项行为。
工作台复用白泽本地策略，在 `127.0.0.1:7879` 使用单独的服务和会话目录。已有白泽服务仍可使用 7878。内置执行者需在本机使用 `project engine enable` 明确授权。
`/work <行为 ID> <目标>` 会向当前执行者提交任务。自动复验需要事先显式开启，详见[权限说明](docs/project-workbench.md)。

如果一个测试执行了目标代码却没发现判断错误，可以[补一条能检出该变异的断言](docs/project-workbench.md#给存活的变异补测试)。`project contracts` 可在本地查看契约和缺少的依据。`project strengthen` 只在业务契约支持、三次隔离对照成立且显式指定 `--apply` 时写入测试。

## 内置编程引擎

需要 macOS 或 Linux、Rust 1.89+ 和 Git。

```sh
cargo build --workspace --locked

# 在当前 Git 工作区执行任务，使用已设置的 OPENAI_API_KEY
target/debug/jiguang run "修复配置解析的空值处理" \
  --model "$JIGUANG_MODEL" \
  --constraint "保留现有配置格式" \
  --verify '["cargo","test","--workspace"]'

# 列出当前工作区的任务，或查看其中一个任务的详情
target/debug/jiguang tasks --limit 20
target/debug/jiguang status
target/debug/jiguang status --events --after 0

# 保留已提交的历史，补充用户输入并开始新的一次运行
target/debug/jiguang resume --input "空配置应使用默认值"
```

从其他目录运行时可通过 `--workspace PATH` 指定仓库。默认状态目录为 `$XDG_DATA_HOME/jiguang`，未设时使用 `~/.local/share/jiguang`。可用 `--data-dir PATH` 指定工作区之外的目录。同一次任务的 `run`、`status` 和 `resume` 使用同一状态目录。

`tasks` 按更新时间从新到旧排列，默认列出 20 条。可用 `--json` 获取 ID、目标、修订版本和更新时间，再将选中的 ID 传给 `status` 或 `resume`。

- `--provider openai` 使用 OpenAI Responses 和 `OPENAI_API_KEY`。`--provider deepseek` 使用 `DEEPSEEK_API_KEY`，默认走 Responses，加 `--protocol messages` 可走 DeepSeek Messages。用 `--model` 指定支持工具调用的模型 ID，单独使用时默认选择 OpenAI。`--endpoint` 可指定完整的协议 URL，替代端点仅在显式指定 `--api-key-env` 时收到对应凭证。模型会收到任务描述、选取的代码和工具输出。
- 回环模型端点直接连接。例如可以用 `--endpoint http://127.0.0.1:1234/v1/responses` 连接本机兼容服务。
- `--profile` 可选择 `auto`、`baseline`、`baseline-v4`、`deepseek-v4-pro` 或 `deepseek-flash-messages` 等配置。新 Run 默认自动选择。普通新任务默认使用 `adaptive`，由模型执行定位、修改和验证，按需提交完整方案。原厂商定向 Profile 可显式选择。对同一连接和模型执行 `resume` 时默认沿用上次生效的版本。`status --json` 保存生效的 Profile 和实际客户端标识。可用 `--profile baseline` 复跑通用配置。
- OpenAI Responses 可显式选择 `--profile openai-responses-v1`。使用按文件版本归并的源码视图、有前置条件的局部编辑和可重放的验收观察。已用 `gpt-6.2-sol` 完成公开 Rust 发行包的跨文件任务。[实跑与对照](docs/tasks/foundations/openai-source-context.md)
- 实验配置 `--profile openai-responses-v2` 沿用 V1 工具，将 `resume --input` 放在历史工具观察之后。 [续跑提示验收](docs/tasks/foundations/README.md#cli-任务与续跑)
- 当旧的续作指令已完成或被替换时，`resume --clear-input --input "当前指令"` 只使用这次的续作输入。任务目标、已登记约束和事件历史保留。仍有效的临时要求可随当前指令重新提供。 [续作验收](docs/tasks/foundations/README.md#cli-任务与续跑)
- Messages 的实验 Profile 可显式选择 `deepseek-v4-pro-v2` 或 `deepseek-flash-messages-v2`。它们缩短有产物可回读的旧工具结果，并保留最近的验收事实。 [同题模型实跑](docs/tasks/foundations/model-budget-baseline.md)
- DeepSeek Flash 和 V4 Pro 的 Messages 连接可加 `--thinking enabled`。恢复默认沿用该模式。带思考的工具回合存入任务的私有回放目录，普通事件保存引用。Flash 可配合 `--profile deepseek-flash-messages-v5`。[真实任务与恢复](docs/tasks/foundations/deepseek-flash-thinking.md)
- 思考模式下的 Flash 可显式选择 `--profile deepseek-flash-messages-v7`，在压缩较早的只读回合时保留更多已读源码。已通过公开 Rust 任务对照和一次真实写后恢复。 [V7 验收](docs/tasks/foundations/README.md#读改验与模型适配)
- Anthropic Messages 的 Claude Sonnet 5 可加 `--thinking adaptive`。签名回放通过本地夹具验证，官方端点验收见 [Messages 任务](docs/tasks/foundations/messages-protocol.md)。
- Claude Sonnet 5.5 默认使用自适应思考。相同配置继续带签名的工具回合时沿用私有请求前缀。 [前缀兼容任务](docs/tasks/foundations/README.md#读改验与模型适配)
- `--verify` 可重复使用，按顺序生成 `check-1`、`check-2` 等验收项。每条命令使用 JSON argv 直接执行。吉光核对退出状态及验证前后的工作区指纹，通过后记录日志引用。
- 用 `--accept '{"id":"behavior","requirement":"空配置使用默认值","argv":["cargo","test","empty_config_uses_defaults"]}'` 指定验收目标、稳定 ID 和对应命令。可与 `--verify` 一起使用，所有登记的检查均须通过。
- 需要证明确切的 Rust 测试时，可登记 `--accept '{"id":"defaults","requirement":"空配置使用默认值","kind":{"cargo_test":{"name":"tests::empty_config_uses_defaults"}},"argv":["cargo","test","--lib"]}'`。命令使用单个 libtest 目标的逐用例文本输出，省略 `--quiet`。其他测试通过、目标被跳过或缺少逐用例输出时均不满足这条验收。
- macOS 可用 `"kind":"isolated_behavior"` 或 `"kind":{"isolated_cargo_test":{"name":"准确的用例名"}}`，让登记验收使用只读候选副本和独立的构建输出。验收结果同时绑定该副本和当前工作区。 [隔离验收用法](docs/tasks/engineering-acceptance/README.md#工程验收合同)
- 可在 `--accept` 增加 `"after_write":"tests/regression.rs"`。该文件被工具确认修改、当前批次结束且仍有工具额度时，吉光提前跑一次对应检查。检查仍按最终工作区快照验收。
- `jiguang run --task-file task.json --model "$JIGUANG_MODEL"` 可从一份 JSON 登记目标、约束和完整验收清单。续跑使用账本中的合同。需要更新时执行 `jiguang revise [TASK] --task-file task.json`。 [任务文件示例](docs/tasks/engineering-acceptance/task-file.md#任务文件示例)
- 多步骤工程任务可在任务合同中要求结构化方案，默认 `adaptive` 支持方案获接受后自动派发。历史 `baseline-v4` 的完整表单与回放仍可显式选择。方案受理后，当前任务版本的 `resume` 和 `resume --profile auto` 保留工程工作流，继续跟踪必需编辑和验收。需要切换到其他工作流时先修订任务合同。 [续跑验收](docs/tasks/foundations/README.md#cli-任务与续跑)
- `resume` 更换模型或连接时，会重新选择对应的上下文策略和模型默认输入、输出上限。已显式设置的额度和旧账本无法确认来源的额度继续生效。更换同一连接的凭据时，原窗口配置继续生效。 [换模型预算规则](docs/tasks/context-and-continuity/README.md#上下文与预算)
- `jiguang revise [TASK]` 可更新 `--goal`、`--constraint` 或验收。修订时传入 `--verify`、`--accept` 会替换检查集。下一次 `resume` 使用新任务版本，同 ID 的旧检查也须重跑。旧 Run 可通过事件查询。
- `--allow-command` 授权验收之外的一条精确 argv。模型请求其他命令时，运行暂停并给出待授权 argv。可通过 `resume --allow-command` 授权该次运行，或用 `resume --input` 提供替代路径。
- Ctrl-C 或 SIGTERM 取消当前运行。恢复会先对账已记账的文件写入。模型凭据缺失时仍可完成本地对账，后续模型步骤等待凭据恢复。对于结果无法确认的中断操作，检查工作区和进程状态后可用 `resume --acknowledge-uncertain` 继续。 [中断对账验收](docs/tasks/foundations/README.md#cli-任务与续跑)
- 如果首次扫描工作区时被取消、超时，或启动时缺少模型凭据，原任务会保留初始模型、Profile 和预算。处理阻碍后用 `resume` 继续，可通过 `--timeout` 等选项调整预算。`status --json` 的 `initial_run_settings` 可查看首轮启动配置。
- `--max-steps`、`--max-tools`、`--timeout`、`--request-timeout`、`--max-input-bytes` 和 `--max-output-tokens` 控制单次运行。新建远端任务用 `--max-tokens` 设置任务累计上限。沿用旧单轮限额的续跑，用同一选项调整单轮额度。请求前预留估算的输入与输出额度，回执后按实际用量结算。缺失用量时保留预留，服务回执越界时记录差额并结束本 Run。
- 独立命令 `run` 和 `resume` 可用 `--max-runs N` 在同一调用中续跑长任务，默认一轮，最多 20 轮。单轮额度用尽、有新进展且副作用均已结算时，同一任务可开始下一轮。任务累计 token 余额不足以发送请求时，自动续跑结束。需要提高累计上限时，显式执行 `resume --max-tokens N`。工作台创建的 `evt_` 任务单次恢复只允许一个 Run，且受原任务和当前项目授权共同限制。
- 如果当前快照只剩登记的格式检查失败，可用 `resume --format-on-closeout CHECK_ID --allow-command JSON_ARGV` 授权对应的单文件 `rustfmt` 并复验。该路径使用本地工具和时间额度，在模型 token 余额为零或凭据暂不可用时也可运行。 [额度耗尽时的收尾](docs/tasks/foundations/README.md#cli-任务与续跑) · [凭据缺失时的收尾](docs/tasks/foundations/README.md#cli-任务与续跑)
- 模型服务返回 429 或 503 且带有效 `Retry-After` 时，吉光按服务提示和本地退避中较长的时间等待。运行预算容不下再次请求时结束当前 Run，已完成的工作可通过 `resume` 续跑。

报告包含验收命令、日志与工作区 diff 的本地路径。Git 指纹涵盖 HEAD、索引、跟踪文件及非忽略的未跟踪文件。内置文件工具接受工作区内的常规文件，覆盖时要求匹配 SHA-256。根目录下未被 Git 忽略的常规 `AGENTS.md` 会作为项目指令载入。普通授权命令以当前用户权限运行，可访问其账户原本有权访问的文件和网络。验证依赖外部输入时，验收命令应自行核对这些输入。

## 最小循环演示

三种模型都走同一个循环，在临时 Git 仓库读取并修改文件，再调用独立的验收命令。Fake 是 `demo` 的默认模型。提前停止脚本省略验证，返回 `Blocked` 和缺失的验收项。

```sh
cargo run -p jiguang-cli -- demo --provider fake
cargo run -p jiguang-cli -- demo --early-stop
```

调用真实模型时，在当前环境设置对应的 API key。OpenAI 的模型 ID 可通过 `JIGUANG_OPENAI_MODEL` 传入。

```sh
cargo run -p jiguang-cli -- demo --provider openai --model "$JIGUANG_OPENAI_MODEL"
cargo run -p jiguang-cli -- demo --provider deepseek --model deepseek-flash
cargo run -p jiguang-cli -- demo --provider deepseek --protocol messages --model deepseek-v4-pro
```

同一套 `--provider`、`--protocol`、`--model` 和预算选项也可用于 `run` 和 `resume`。当前验收过的连接及配置见 [模型支持清单](docs/model-support.md)。

## 离线验证

```sh
cargo test --workspace --locked
python3 evals/run.py
```

可以通过 `run --fake-script PATH` 或 `resume --fake-script PATH` 提供 JSON 动作序列。每次运行从该脚本的第一项开始。

```json
[
  {"action":"tool","call":{"tool":"read_file","path":"src/lib.rs"}},
  {"action":"tool","call":{"tool":"verify","criterion_id":"check-1"}},
  {"action":"finish","message":"检查结束。"}
]
```

## 项目文档

- [项目愿景](docs/vision.md)
- [技术架构](docs/architecture.md)
- [可替换 AI 客户端架构](docs/ai-client-architecture.md)
- [生产级 Agent Loop 设计](docs/production-agent-loop.md)
- [Agent Loop 可行性评估](docs/agent-loop-feasibility.md)
- [技术选型](docs/technical-stack.md)
- [P0-1 消息与模型接口](docs/p0-1-model-interface.md)
- [模型支持清单](docs/model-support.md)
- [目录结构](docs/repository-layout.md)
- [开发任务](docs/tasks/README.md)
- [固定评估任务](evals/README.md)

吉光代码按 [Apache-2.0](LICENSE) 授权。并入的 `crates/baize-*` 保留 [MIT 许可及版权声明](LICENSE-Baize)。
