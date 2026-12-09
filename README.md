# 吉光 · Jiguang

吉光是一个用 Rust 实现的本地 coding agent。它在 Git 工作区里调查代码、应用修改、运行验收命令，并在工作区之外保存事件、diff 和验证日志。CLI、模型适配器、工具和完成判定可通过脚本化模型离线验证。

## 构建并运行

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
- 可在 `--accept` 增加 `"after_write":"tests/regression.rs"`。该文件被工具确认修改、当前批次结束且仍有工具额度时，吉光提前跑一次对应检查。检查仍按最终工作区快照验收。
- 多步骤工程任务可在任务合同中要求结构化方案，默认 `adaptive` 支持方案获接受后自动派发。历史 `baseline-v4` 的完整表单与回放仍可显式选择。方案受理后，当前任务版本的 `resume` 和 `resume --profile auto` 保留工程工作流，继续跟踪必需编辑和验收。需要切换到其他工作流时先修订任务合同。 [续跑验收](docs/tasks/foundations/README.md#cli-任务与续跑)
- `jiguang revise [TASK]` 可更新 `--goal`、`--constraint` 或验收。修订时传入 `--verify`、`--accept` 会替换检查集。下一次 `resume` 使用新任务版本，同 ID 的旧检查也须重跑。旧 Run 可通过事件查询。
- `--allow-command` 授权验收之外的一条精确 argv。模型请求其他命令时，运行暂停并给出待授权 argv。可通过 `resume --allow-command` 授权该次运行，或用 `resume --input` 提供替代路径。
- Ctrl-C 或 SIGTERM 取消当前运行。恢复会先对账已记账的文件写入。对于结果无法确认的中断操作，检查工作区和进程状态后可用 `resume --acknowledge-uncertain` 继续。
- 如果首次扫描工作区时被取消、超时，或启动时缺少模型凭据，原任务会保留初始模型、Profile 和预算。处理阻碍后用 `resume` 继续，可通过 `--timeout` 等选项调整预算。`status --json` 的 `initial_run_settings` 可查看首轮启动配置。
- `--max-steps`、`--max-tools`、`--max-tokens`、`--timeout`、`--request-timeout`、`--max-input-bytes` 和 `--max-output-tokens` 控制单次运行。请求前预留输入估算和输出上限，回执后按实际用量结算。缺失用量时保留预留，服务回执越界时记录差额并结束本 Run。
- `run` 和 `resume` 可用 `--max-runs N` 在同一调用中续跑长任务，默认一轮，最多 20 轮。当前轮因预算终止、有新的工具观察且副作用都已结算时，同一任务才开始下一轮。每轮继续使用指定的时间、步数和 token 上限。
- 模型服务返回 429 或 503 且带有效 `Retry-After` 时，吉光按服务提示和本地退避中较长的时间等待。运行预算容不下再次请求时结束当前 Run，已完成的工作可通过 `resume` 续跑。

报告包含验收命令、日志与工作区 diff 的本地路径。Git 指纹涵盖 HEAD、索引、跟踪文件及非忽略的未跟踪文件。内置文件工具接受工作区内的常规文件，覆盖时要求匹配 SHA-256。根目录下未被 Git 忽略的常规 `AGENTS.md` 会作为项目指令载入。授权命令以当前用户权限运行，可访问其账户原本有权访问的文件和网络。验证依赖外部输入时，验收命令应自行核对这些输入。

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

[Apache-2.0](LICENSE)
