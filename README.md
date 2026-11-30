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

# 查看当前工作区最近的任务，或在命令后指定任务 ID
target/debug/jiguang status
target/debug/jiguang status --events --after 0

# 保留已提交的历史，补充用户输入并开始新的一次运行
target/debug/jiguang resume --input "空配置应使用默认值"
```

从其他目录运行时可通过 `--workspace PATH` 指定仓库。默认状态目录为 `$XDG_DATA_HOME/jiguang`，未设时使用 `~/.local/share/jiguang`。可用 `--data-dir PATH` 指定工作区之外的目录。同一次任务的 `run`、`status` 和 `resume` 使用同一状态目录。

- `--provider openai` 使用 OpenAI Responses 和 `OPENAI_API_KEY`，`--provider deepseek` 使用 DeepSeek Responses 和 `DEEPSEEK_API_KEY`。用 `--model` 指定支持函数调用的模型 ID。单独使用 `--model` 时默认选择 OpenAI。`--endpoint` 可指定完整的替代 Responses URL，`--api-key-env` 可显式选择凭证变量。模型会收到任务描述、选取的代码和工具输出。
- `--verify` 可重复使用，按顺序生成 `check-1`、`check-2` 等验收项。每条命令使用 JSON argv 直接执行。吉光核对退出状态及验证前后的工作区指纹，通过后记录日志引用。
- `--allow-command` 授权验收之外的一条精确 argv。模型请求其他命令时，运行暂停并给出待授权 argv。可通过 `resume --allow-command` 授权该次运行，或用 `resume --input` 提供替代路径。
- Ctrl-C 或 SIGTERM 取消当前运行。恢复会先对账已记账的文件写入。对于结果无法确认的中断操作，检查工作区和进程状态后可用 `resume --acknowledge-uncertain` 继续。
- `--max-steps`、`--max-tools`、`--max-tokens`、`--timeout`、`--request-timeout`、`--max-input-bytes` 和 `--max-output-tokens` 控制单次运行。Token 预算根据已返回的用量结算，可能被最后一个在途请求消耗超过。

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
```

同一套 `--provider`、`--model` 和预算选项也可用于 `run` 和 `resume`。两家模型的协议见 [OpenAI Responses](https://developers.openai.com/api/reference/resources/responses/methods/create) 和 [DeepSeek Responses](https://api-docs.deepseek.com/guides/responses_api/)。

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
- [技术选型](docs/technical-stack.md)
- [P0-1 消息与模型接口](docs/p0-1-model-interface.md)
- [模型支持清单](docs/model-support.md)
- [目录结构](docs/repository-layout.md)
- [开发任务](docs/tasks/README.md)
- [固定评估任务](evals/README.md)

[Apache-2.0](LICENSE)
