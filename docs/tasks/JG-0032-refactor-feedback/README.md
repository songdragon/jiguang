# JG-0032 观察吉光重构并改进执行引导

[任务索引](../README.md) · [代码设计与评审约定](../../code-design.md)

## 目标

使用 `6482388` 的吉光对自身 CLI 发起一次行为保持型重构。把 `revise` 的任务变更计算从
主分派中抽出，保留任务锁、账本事件、修订规则、错误码和用户输出。该命令的纯计算边界小，
可以用旧版二进制对照验证，适合观察吉光能否自行完成修改和验收。

## 设计与验收

- [x] 在隔离副本用真实本机模型执行，记录读写范围、失败、验收与最终补丁。
- [x] 用装有同一任务的账本快照建立行为对照，并对每份候选进行编译和补丁审查。
- [x] 根据实际输出，修改与已观察问题相关的 Prompt 和工具。
- [x] 用相同基线、任务和外置验收复跑，并用同一 Fake 行为脚本对照新旧工具。

[外置验收](evidence/check_revise.py)先检查变更范围、提取形态和格式，再离线编译候选。
随后向同一 Git 工作区的两份账本副本执行 12 种 CLI 操作，逐例比较退出码、标准输出、标准错误、
任务对象和账本序号。旧版对旧版的行为对照通过 12/12。两份 Gemma 候选在编译门槛失败。
后续 DeepSeek 候选的行为等价对照通过 12/12。

## Gemma 实跑记录

2026-12-01 使用本机 Ollama 0.40.19 的 `gemma4:26b`（模型摘要前缀 `5571076f3d70`）。
吉光使用 `openai-responses-v2` 连接回环 Responses 端点。测试转发器禁用模型思考，
所有候选从 `6482388` 导出，状态目录独立。单轮最多 14 次模型请求、28 次工具调用、
100,000 tokens 和 300 秒。每轮登记同一个 `revise-equivalence`。

| 运行 | 请求 / 工具 | 结果 | 观察 |
| --- | ---: | --- | --- |
| 原版自主运行 | 2 / 2 | `NeedsInput` | 读目标源码前申请执行 `cargo test --workspace --locked`。 |
| 原版放行该命令后续跑 | 14 / 14 | `BudgetExhausted` | 全量测试仅在编辑前通过。登记验收在基线失败。之后写了两份 Rust 文件，未在最终快照验收。 |
| 仅加第一版仓库提示 | 2 / 2 | `NeedsInput` | 把登记的验收 ID 包装成 `run_command ["verify","revise-equivalence"]`。 |
| 明确工具调用格式并更新工具 | 2 / 2 | `NeedsInput` | 请求未预先授权的 `cargo fmt --all --check`。 |
| 更新后的工具、定位提示及预授权 Cargo 命令 | 11 / 7 | `Failed` | 读到目标分支并写入一次，随后反复读取重叠区间，连续三次收到无动作的完成响应。登记验收未执行。 |

完整事件、参数和状态保存在本地实验目录 `target/jiguang-refactor-observation.KuK386`。
两个候选补丁保留了吉光生成的内容，评估者未在隔离副本修改 Rust。

## 对 Gemma 候选的审查

- [原版候选](evidence/original-candidate.diff)试图将整个命令搬到新模块，把锁、账本和输出也迁走。
  补丁误替换了相似的 `Action::Run` 分支头部，并使用不存在的 `task_id` 字段。
  离线编译报 7 项错误，包括分支语法错误和模块无法导入。工具日志记录了一次文本匹配失败，
  后续成功匹配的片段仍落在错误的分支。
- [定向复跑候选](evidence/focused-candidate.diff)改到了正确分支，但移除了账本写入和用户输出，
  留下错位的闭合括号，也没有添加计划中的计算函数。离线编译报 `unexpected closing delimiter`。
  `edit_file` 成功证明字节替换已执行，行为仍需独立验收。原分派函数圈复杂度为 17，
  两份候选语法无效，无法比较提取后的圈复杂度。

两份候选均保留在隔离副本。小步提取本身合理，这两份补丁均达不到合入条件。
定位提示和提前授权减少了最后一轮的命令中断。这轮试验只能评价组合调整的结果，
暂时无法判断提示词对最终代码质量的影响。

## 已调整的引导和工具

- [仓库 Prompt](../../../AGENTS.md#验证)写明内置 `verify` 的参数，交代调用方统一执行全量交付检查的时机。
  [代码设计约定](../../code-design.md#实现前的设计)要求单分支提取优先沿用现有参数类型和原模块内的私有函数，
  限制为了拆分而迁移锁与账本等副作用的范围。
- [命令准备逻辑](../../../crates/jiguang-platform/src/tools.rs)对未授权的
  `run_command ["verify", "<已登记 ID>"]` 返回带正确参数的可恢复错误。
  显式授权仍优先，其他未授权命令仍进入审批。实际验收由内置 `verify` 执行并记账。
  命令授权判断集中在 `prepare_command`，独立于工具分派，两个函数的圈复杂度分别为 6 和 5。
- [同脚本新旧对照](evidence/verify-routing.json)显示，旧版在误调用时停在 `NeedsInput`。
  新版同一轮返回纠错提示，接受直接工具调用并以 `Completed` 结束。
  [自动化回归](../../../crates/jiguang-cli/tests/smoke.rs)覆盖该路径。

## DeepSeek 同题复验

2026-12-01 通过官方 API 调用 `deepseek-flash`。官文将该 ID 对应到
DeepSeek-V4.1-Flash-1017，账户的 `/models` 也返回了 `deepseek-flash`。
[DeepSeek 更新日志](https://api-docs.deepseek.com/updates/#deepseek-v41-flash-1017-update)

与 Gemma 定向复跑共用同一吉光二进制、源码起点、仓库提示、任务约束、登记验收、
命令授权和运行上限。DeepSeek 使用 Messages、`deepseek-flash-messages-v5` 和启用思考，
Gemma 使用 Responses、本机端点及关闭思考。比较反映两套实际运行配置在本题的差异。

- 吉光在一轮内完成，共 7 次模型请求、10 次工具调用、43,459 个已知 tokens，用时 23.1 秒。
  先对未改动基线调用 `verify`，观察到重构条件未满足，再读目标分支并实施一次编辑。
  最后一次 `verify` 退出码为 0，验证前后的工作区快照一致。最终状态为 `Completed`。
- 候选只改动 `commands.rs`。新增同文件私有函数 `revise_task`，复用原参数类型与
  `checks`，保留主分派的任务选择、锁、账本写入和输出。主分派圈复杂度由 17 降至 11，
  新函数为 7。规则仍执行原有决策，复杂度降幅体现的是职责拆分。
- 独立复验通过格式、严格 Clippy、92 个 workspace 测试和 12 项 CLI 行为对照。
  候选保留在隔离副本。本题结果支持模型和运行配置会影响吉光交付质量，单题无法区分模型、
  协议、Profile 和思考设置各自的贡献。

[DeepSeek 候选补丁](evidence/deepseek-flash-candidate.diff) ·
[验收回执](evidence/deepseek-flash-receipt.json)

## GPT-6.1-Sol 与 DeepSeek 同题对照

2026-12-01 用两个新 Git 副本，从同一源码树重跑。两次使用相同的吉光二进制、目标、
约束、验收脚本及预算。GPT-6.1-Sol 使用官方 Responses 和 `openai-responses-v2`。
DeepSeek-V4.1-Flash-1017 使用官方 Messages、`deepseek-flash-messages-v5` 和启用思考。
[GPT-6.1 Sol 模型文档](https://developers.openai.com/api/docs/models/gpt-6.1-sol)

| 模型 | 终局 | 请求 / 工具 | 已知 tokens | 用时 | 独立复验 |
| --- | --- | ---: | ---: | ---: | --- |
| GPT-6.1-Sol | `Completed` | 5 / 6 | 24,577 | 32.0 秒 | CLI 等价 12/12、workspace 测试 92/92 |
| DeepSeek-V4.1-Flash-1017 | `Completed` | 12 / 11 | 80,990 | 67.0 秒 | CLI 等价 12/12、workspace 测试 92/92 |

两次均单轮完成、无审批中断。登记验收根据同一终局快照入账，两份候选也都通过独立的
格式和严格 Clippy 检查。均只改动 `commands.rs`，主分派圈复杂度由 17 降至 11，
提取出的计算函数为 7，保留了任务锁、事件和 CLI 输出。

GPT-6.1-Sol 将 `&Task` 传入私有函数，只克隆一次。DeepSeek 在调用处克隆整个任务后，
又在函数内克隆一次，因此本组更倾向 GPT-6.1-Sol 的补丁。DeepSeek 此次在 Run 内另外执行了
格式修整、Clippy 和全量测试，登记验收跑了两次，用时包含这些额外命令。此前同配置的
DeepSeek 单次用时为 23.1 秒。当前数据适合比较本题的交付过程，单题和单次用时不足以稳定排序。

[GPT-6.1-Sol 候选](evidence/pair-openai-candidate.diff) ·
[DeepSeek 候选](evidence/pair-deepseek-candidate.diff) ·
[对照回执](evidence/provider-pair-receipt.json)

两份补丁留在隔离副本。另行复跑自动续跑的 Responses 夹具，确认首轮耗尽预算后，下一轮
沿用原 Task 和已通过的验收证据。跨进程中断与真实修改的恢复证据见
[JG-0030](../JG-0030-self-development-interruption/README.md)。

## 回归

吉光主工作区格式检查、严格 Clippy 和 93 个 workspace 测试通过。
固定 Fake 评估完成 20/20，其中 4/4 个中断用例恢复成功，错误完成 0 个。
