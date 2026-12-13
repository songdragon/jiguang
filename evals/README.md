# 固定评估任务

`tasks/cases.py` 定义 20 个 Git 工作区任务，包括 6 个缺陷修复、6 个功能、4 个跨文件修改、4 个恢复场景。14 个标为开发集，6 个标为保留集。每题有固定初始 Git 树、目标、脚本化动作和独立的功能断言。

```sh
cargo build -p jiguang-cli --locked
python3 evals/run.py
python3 evals/run.py --split dev
python3 evals/run.py --split holdout
python3 evals/run.py --case after-write
```

运行器为每题创建临时仓库，把模型脚本和验收程序放在仓库外。CLI 的语法检查和外部功能验收独立运行。恢复场景分别注入意图提交失败、写入后的提交失败、证据过期和命令执行中的 SIGTERM。测试同时检查持久化结果、Git 状态及受影响工具的实际执行次数。

结果包含任务集、初始树、终局、外部验收、恢复、耗时、模型调用数、工具调用数和可观察的 token 用量。Fake Provider 的用量记录为未知。该基线度量本地执行链；真实模型的任务完成率需要单独运行。保留集在同一开发仓库可见，盲测时应把它及独立验收器移到评估环境。

[首轮离线结果](baseline.json)

## 合并工作台离线验收

执行 `cargo build --workspace --offline --locked` 后运行 `python3 -B evals/workbench.py`。需要能执行隔离复验的宿主。脚本使用临时 Git 仓库、独立数据目录、回环 daemon 和本机模拟 Messages 端点。两组模型名只选择请求协议，环境不传厂商凭据。依次检查同一会话换模型、两次实际验证、累计费用、余额不足、缺回执以及重启后的再次拦截。还会从另一仓库省略 `--path` 发起写入，核对只有客户端仓库被修改，并检查失败回合的 JSON 和退出码、收紧授权后恢复任务的实际步数。任何断言失败都会退出，临时仓库和服务随即清理。

20 道固定题的空文件使用读回执加 `apply_patch`，新文件使用创建语义。中断试验在故障注入前取得文件版本，未开始的修改在恢复后重新读取，已写入的修改只做对账。独立功能断言仍在任务以外运行。

`python3 -B evals/strengthen.py` 使用同一调试构建和仅监听本机的模拟 Messages 端点。需具备匹配 Rust 工具链的 `llvm-tools-preview` 和隔离执行环境。临时 Rust 项目把测试放在实现之前，检查插入断言后的行号、存活诊断回填、同一变异的再次对照、余额拦截、缺回执后的跨模型拦截，以及生成期间改变测试、引用文档或确认记录后的写回保护。见 [JG-0346](../docs/tasks/JG-0346-strengthen-tests/README.md)。

`python3 -B evals/contracts.py` 对当前 `target/debug/jiguang` 做离线契约验收。先执行 `cargo build --offline --locked`，确保上述 LLVM 工具、历史提交 `12d92155` 及其 Cargo 依赖已在本机。脚本逐题建立临时仓库，取 JG-0347 中的原始提议交给 Fake，不加载厂商凭据。共用同一二进制，写回正控另用 `rustc --test` 复核。标准输出是证据 JSON，进度写入标准错误。见 [JG-0348](../docs/tasks/JG-0348-business-contracts/README.md)。

### 自然语言契约对照

[JG-0349](../docs/tasks/JG-0349-natural-language-contracts/README.md) 沿用上节的 Rust、LLVM、Cargo 依赖和 Git 对象。保留 JG-0348 对应提交 `19419ed` 的独立调试二进制，以下 `JG0348_BINARY` 是它的绝对路径。命令从仓库根目录运行，默认启用 Python 断言。逐条结果输出到标准输出，不会写入被开发的工作树。

```sh
cargo build --locked --offline
python3 -B evals/contract_compare.py --binary "$JG0348_BINARY"
python3 -B evals/contract_compare.py
python3 -B evals/contract_compare.py --candidate
python3 -B evals/contract_controls.py
python3 -B evals/contract_blind.py 1
python3 -B evals/contract_blind.py 2
python3 -B evals/contract_latency.py "$JG0348_BINARY"
```

- `contract_compare.py` 为每条非空历史提议创建独立临时仓库，隔离引擎状态并固定执行文件。默认测试普通命令，`--candidate` 使用相同项目库的测试目标，在临时仓库中启用三类候选解释并以 Fake 调用 `Project::strengthen`。该参数只属于评测脚本。逐笔核对文件差异、恢复副本、变异位置及新增断言的独立失败行。
- `contract_controls.py` 另行覆盖反向预期、原版缺陷、撤销后重新登记、额外条件、可复用前提和仅预览。`contract_latency.py` 交替运行只读检查，计时包含 CLI 启动和快照读取。
- `contract_blind.py` 先校验[冻结摘要](../docs/tasks/JG-0349-natural-language-contracts/evidence/program-freeze.txt)，Rust 测试只接收 [题面](fixtures/contracts/inputs1.json)，进程退出后 Python 再用[标签](fixtures/contracts/labels1.json)判分。[保留组](fixtures/contracts/inputs2.json)与首组共用生成模板。判分区分布尔和整数，把歧义样例上的推导和实际授权分开计数。此项不写文件、不证明真实业务文本的泛化能力。不能将已公开的样本重新当作独立的发布标注。

### 跨项目语义盲测

独立出题的语料位于 `evals/fixtures/contracts/independent/`。题面只包含登记原文、决策、项目、函数签名与实参，判定目标是该调用的唯一业务结果。负例标签为 `null`，明确要求返回 `false` 或零均计入正例。先校验冻结摘要和分组，逐批保存预测和构建摘要。Rust 进程只接收题面副本，退出后再由 Python 读取标签。每类至少 20 条正例和 20 条负例，正例正确率不低于 80%，错误授权与误写必须为零。评分未过时脚本返回 1，仍输出完整分项统计。不要更改题面、删掉未识别条目或将修复后对同组的重放当作首次盲测。

```sh
python3 -B evals/test_contract_blind.py
python3 -B evals/contract_seal.py
python3 -B evals/contract_blind.py A
python3 -B evals/contract_blind.py B
python3 -B evals/contract_blind.py C
cargo build --offline --locked
python3 -B evals/contract_transfer.py C
```

`contract_blind.py --binary PATH` 可使用预先保留的 `jiguang-project` 库测试可执行文件，`--predictions FILE` 保存逐条推导和获准结果。`contract_transfer.py` 按项目、语义类别和正负分层，每层固定选择 ID 排序第一条，与评分无关。在独立临时 Rust 仓库植入可检出的边界，负例也让原实现与 Fake 提议一致，检查吉光能否在这样的诱因下仍拒绝误写。只在已完成盲判后构造这些夹具。每次实际写回都另用 `rustc --test` 独立验证文件差异与失败行。该实验检验发布链路，不能估计对真实开源项目的自动写回率。

### 可选的本机语义诊断

不影响上述验收。`contract_translation.py` 单独测试把需求翻译为受限表达式的可行性。只有显式加 `--translate` 才向 `127.0.0.1:11434` 的 Ollama 发送冻结的合成题，要求本机已有量化的 `gemma4:26b`，不会下载权重。默认仅对现有文件离线评分。两次推理都不读取答案和项目源码。第二次提示加入单个实参，独立判断该结果是否唯一，不接收首次输出。同一模型两次同意仅计为建议，绝不喂给写回判定。文件按独占创建，避免覆盖旧记录。

```sh
D=target/contract-local
mkdir -p "$D"
python3 -B evals/contract_translation.py B "$D/rule.jsonl" --translate
python3 -B evals/contract_translation.py B "$D/rule.jsonl" --review "$D/review.jsonl" --translate
python3 -B evals/contract_translation.py B "$D/rule.jsonl"
python3 -B evals/contract_translation.py B "$D/rule.jsonl" --review "$D/review.jsonl"
```

## 历史任务列表兼容性

使用支持任务账本且尚未提供 `tasks` 的旧版二进制创建账本，再用当前二进制读取。检查覆盖任务修订、
并列时间戳、默认和显式上限、未启动任务、终端转义以及工作区隔离。

```sh
python3 evals/task_list_check.py --baseline /path/to/older/jiguang \
  --candidate target/debug/jiguang --build
```

`--build` 使用锁定的离线依赖构建当前 CLI。测试基线与结果见 [JG-0024](../docs/tasks/foundations/README.md#cli-任务与续跑)。

## 同模型配对评估

[最小循环与六题配对评估](paired/README.md) 记录六道冻结的真实仓库任务、离线运行器和独立补丁评分。

## 真实模型基线

`live.py` 运行普通 Rust CLI，调用所选官方 API。默认跑单文件修复、用失败检查复现后修复、跨文件配置三题。每次提供新的 `--out` 目录，退出后可查看 argv、Task/Run 状态、事件、diff、工具产物和外部检查结果。工作区仅包含合成夹具。Python 检查器限制夹具代码使用的语法和能力，外部验收还使用不同输入。

```sh
cargo build -p jiguang-cli --locked
python3 evals/live.py --provider deepseek --model deepseek-flash --out /tmp/jiguang-deepseek-baseline
python3 evals/live.py --provider deepseek --protocol messages --model deepseek-v4-pro --out /tmp/jiguang-messages-baseline
python3 evals/live.py --provider deepseek --protocol messages --model deepseek-v4-pro --thinking enabled --out /tmp/jiguang-messages-thinking
python3 evals/live.py --provider anthropic --protocol messages --model claude-sonnet-5 --thinking adaptive --out /tmp/jiguang-anthropic-adaptive
python3 evals/live.py --provider anthropic --protocol messages --model claude-sonnet-5-5 --thinking adaptive --out /tmp/jiguang-anthropic-prefix
python3 evals/live.py --provider openai --model "$JIGUANG_OPENAI_MODEL" --out /tmp/jiguang-openai-baseline
```

对应的 API key 通过环境传入。`--case` 可重复选择用例。结果只保存模型、预算和运行证据。[DeepSeek 首次实跑](../docs/tasks/foundations/README.md#读改验与模型适配)

### Profile 对照

对同一二进制和模型分别加 `--profile baseline` 与 `--profile deepseek-v4-pro`，为每次运行提供新的 `--out`。DeepSeek Flash 的 Messages 对照使用 `--profile deepseek-flash-messages`。可用 `--profile auto` 验证默认选择。每题保存有效 Profile、客户端、初始树、终局、用量和耗时。有效调用以已结算工具为分母，成功工具和实际运行后返回非零退出码的验收调用计为有效。参数错误、待授权调用及模型响应错误另行检查。 [V4 Pro 对照](../docs/tasks/foundations/README.md#读改验与模型适配)

### 写后中断恢复

`recover.py` 使用 SQLite 触发器拒绝合成仓库内首次写入的结果提交。默认启动本地 Responses 夹具，`--fixture-protocol messages` 从 Messages 开始。保存同配置与换配置的首个恢复请求，验证调用 ID、批次进度和未启动项。第三个场景模拟用户写入不同内容，确认恢复在模型请求前停下。

```sh
python3 evals/recover.py --out /tmp/jiguang-recovery-fixtures
python3 evals/recover.py --fixture-protocol messages --out /tmp/jiguang-recovery-messages-fixtures
python3 evals/recover.py --fixture-protocol messages --fixture-thinking --out /tmp/jiguang-recovery-thinking-fixtures
python3 evals/recover.py --fixture-protocol messages --fixture-anthropic-adaptive --out /tmp/jiguang-recovery-anthropic-fixtures
python3 evals/recover.py --fixture-protocol messages --fixture-anthropic-prefix --out /tmp/jiguang-recovery-anthropic-prefix-fixtures
python3 evals/recover.py --official deepseek --model deepseek-v4-pro --out /tmp/jiguang-recovery-same
python3 evals/recover.py --official deepseek --model deepseek-v4-pro --resume-model deepseek-flash --out /tmp/jiguang-recovery-switch
python3 evals/recover.py --official deepseek --protocol messages --model deepseek-v4-pro --out /tmp/jiguang-recovery-messages
python3 evals/recover.py --official deepseek --protocol messages --model deepseek-v4-pro --resume-protocol responses --out /tmp/jiguang-recovery-messages-to-responses
python3 evals/recover.py --official deepseek --protocol messages --model deepseek-v4-pro --thinking enabled --out /tmp/jiguang-recovery-thinking
python3 evals/recover.py --official anthropic --protocol messages --model claude-sonnet-5 --thinking adaptive --out /tmp/jiguang-recovery-anthropic
python3 evals/recover.py --official anthropic --protocol messages --model claude-sonnet-5-5 --thinking adaptive --out /tmp/jiguang-recovery-anthropic-prefix
python3 evals/recover.py --official deepseek --protocol messages --model deepseek-flash --profile deepseek-flash-messages-v3 --out /tmp/jiguang-recovery-version-id
```

官方模式使用相应 API key，并以独立行为检查和单次实际写入判断是否恢复成功。 [恢复验收记录](../docs/tasks/foundations/README.md#cli-任务与续跑)

官方模式可加 `--reproduce-before-edit`，先用 Fake 调度真实行为检查，将初始失败记入账本，再由官方模型写入和恢复。回执同时核对失败证据与首次写入的顺序。 [跨 Run 失败证据验收](../docs/tasks/foundations/README.md#读改验与模型适配)

官方写后恢复可用 `--resume-binary /path/to/verified/jiguang` 在同一 Task 上切换 CLI 产物。`--binary` 用于初次写入，回执分别记录两个二进制摘要。可同时使用 `--resume-model` 和 `--resume-protocol` 复验模型和客户端更换。

指定 `--resume-provider` 和 `--resume-model` 可将恢复请求发给另一家官方服务。
初次写入和恢复进程各仅读取所选服务的 API key。需要为目标 Messages 连接选择思考模式时使用
`--resume-thinking`。回执核对原 Run、对账与首个模型请求的顺序、最终快照和独立验收。

```sh
python3 evals/recover.py --official deepseek --protocol messages --model deepseek-flash \
  --thinking enabled --profile deepseek-flash-messages-v5 \
  --resume-provider openai --resume-model gpt-6.2-sol --out /tmp/jiguang-deepseek-to-openai
python3 evals/recover.py --official openai --model gpt-6.2-sol --profile openai-responses-v1 \
  --resume-provider deepseek --resume-model deepseek-flash --resume-protocol messages \
  --resume-thinking enabled --out /tmp/jiguang-openai-to-deepseek
```

### 固定版本的真实 Rust 项目

`rust_project.py` 校验并解包公开的 `semver 1.0.28`，在临时 Git 工作区给真实模型一个涉及解析与公共文档的任务。模型通过配置的 Cargo 验收复现、修改和复验。仓库外的独立验收检查 wildcard、预发行匹配、非法前缀、两个源码文件的改动范围，以及三个公开解析方法各自具备前缀说明。 [上游发行包](https://docs.rs/crate/semver/1.0.28)

传入 `--documentation-criterion` 时，三个方法的前缀说明作为独立的 CLI 验收项，与 Cargo 行为检查共同绑定最终工作区快照。评估结果记录是否启用了该项。文档文字与行为是否一致仍需核对补丁。

```sh
python3 evals/rust_project.py --archive /path/to/semver-1.0.28.crate \
  --out /tmp/jiguang-semver-real-loop
```

默认选择 DeepSeek V4 Pro Messages 思考模式并读取 `DEEPSEEK_API_KEY`。用 `--thinking disabled` 进行同题模式对照。验收依据带实际 diff、Task/Run、CLI 终局和外部 Cargo 结果的回执。 [生产候选验收](../docs/tasks/foundations/release-baseline.md)

`--project percent-encoding` 使用 `percent-encoding 2.3.2`，要求新增严格解码 API、保留宽松行为，并报告非法转义的原输入字节偏移。CLI 先以缺失 API 的编译错误复现基线。随后四项验收分别覆盖默认特性、关闭默认特性、文档测试及 Rust 1.51 编译。独立验证再核对保留用例、零分配、Rustdoc、两个源码路径和四项回执是否对应最终快照。`--upstream-rustc` 需传入实际的 Rust 1.51.0 编译器。 [上游发行包](https://docs.rs/crate/percent-encoding/2.3.2) · [运行记录](../docs/tasks/foundations/second-public-rust-project.md)

```sh
python3 evals/rust_project.py --project percent-encoding \
  --archive /path/to/percent-encoding-2.3.2.crate \
  --upstream-rustc /path/to/rustc-1.51.0/bin/rustc \
  --provider deepseek --model deepseek-flash --protocol messages \
  --profile deepseek-flash-messages-v5 --out /tmp/jiguang-percent-encoding-real-loop
```

## 直连发布候选构建

`release_candidate.py` 使用 Python 3.11 或更新版本。传入所选工具链的实际 Cargo 和 rustc、已缓存的 crates.io registry，以及一个不存在的输出目录。脚本快照当前工作树的构建输入，按锁文件校验缓存归档。在两个独立的源码、Cargo 和构建目录离线执行锁定的优化构建。每轮输出二进制、编译事件、普通与构建期依赖图。`manifest.json` 保存构建输入和产物的摘要，并核对两轮依赖图及二进制是否完全相同。

```sh
python3.11 evals/release_candidate.py \
  --cargo "$(rustup which --toolchain 1.89.0 cargo)" \
  --rustc "$(rustup which --toolchain 1.89.0 rustc)" \
  --registry "${CARGO_HOME:-$HOME/.cargo}/registry" \
  --out /tmp/jiguang-direct-release
```

交叉构建可传入 `--target`、目标链接器及相应的 `--cc`、`--cxx` 和 `--ar`，并在目标系统使用生成的 `jiguang` 运行独立验收。发布与运行回执见 [生产候选评估](../docs/tasks/foundations/release-baseline.md)。

## 项目关联推荐

在包含历史提交的完整吉光仓库执行 `cargo build --release -p jiguang-cli --locked --offline` 和 `python3 -B evals/discovery.py`。脚本创建独立的本地克隆和数据目录，使用当前 Release 读取不同历史版本，不运行历史项目里的测试或脚本。缺少原始提交时需要完整历史才能比较，脚本不会去远端补拉。

第一组检查 JG-0342 的变更路径、目标名、无登记变动、冷启动和热读取，并在隐藏任务总结和测试变更加分后核对四条关联。第二组按事先选定的 10 个提交、查询文件、参考测试名，比较整文件默认候选列表与推荐前两项，并用 `--production-only` 复算取消测试变更加分后的名次。标签放在评分器和任务记录里，不进入项目发现的输入。这里衡量指定测试的找回能力，不衡量覆盖率、模型编码效果或测试通过率。具体命中和漏项见 [JG-0343](../docs/tasks/JG-0343-behavior-discovery/README.md)。
