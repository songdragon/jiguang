# JG-0013 真实任务的上下文回放与 token 预算

[任务索引](../README.md) · [生产循环设计](../../production-agent-loop.md) · [真实 Rust 项目记录](release-baseline.md)

## 背景与原因

固定 `semver 1.0.28` 实跑中，DeepSeek V4 Pro Messages 思考配置在修改前耗尽预算。第 12 次请求前已知用量为 126,464 token，剩余 3,536。该次请求实际输入 28,863、输出 1,679，最终记账 157,006，超过设置的 130,000。调用前按编码字节和剩余输出做限制，实际输入用量在返回后计入。 [实际调用及用量](evidence/0011-semver-thinking-enabled.json)

## 目标与验收

- [x] 定义总预算、输入估计、输出预留和服务实际回执的语义。按适配器与模型校准预估，记录超差和未知用量。
- [x] 请求发出前把输入估计和输出预留都纳入剩余总预算。保留必需任务项和可恢复批次。无法构造有效请求时报出具体预算缺口。
- [x] 让长文件读取和工具结果回放能在预算内推进。原生调用和结果继续成组，思考块原样保留，全文可按产物回读。
- [x] 用固定夹具覆盖剩余预算、输入超限、使用量异常及无用量场景。用同一公开 Rust 任务比较修改前后的完成结果、各轮用量、误报完成和工具有效率。

## 过程与取舍

先保留真实失败样本及同题模式对照。输入估计以实际提交的语义和协议内容为依据。通过适配器支持准确 token 计量的模式需要单独验证，有差异的端点保留可解释的预估和实际回执。

OpenAI 提供 Responses 请求计数接口。Anthropic 提供 Messages 输入估算接口。DeepSeek 文档提供离线 tokenizer 示例，并以线上 usage 为计量依据。按具体连接和模式核验能力，不把兼容协议的计数端点视为当然可用。 [OpenAI Responses 输入计数](https://developers.openai.com/api/reference/resources/responses/subresources/input_tokens/methods/count) · [Anthropic Messages 计数](https://platform.claude.com/docs/en/build-with-claude/token-counting) · [DeepSeek 用量](https://api-docs.deepseek.com/quick_start/token_usage/)

当前实现使用已编码请求估算。官方 DeepSeek Messages 的 V4 Pro 和 Flash 分别在已观测样本中最高约 0.322 和 0.309 token/字节。两个配置的输入预留均为每两字节一个 token 再加 128。其余 HTTP 路径按每字节一个 token 加 128。估计包含安全余量，服务用量仍可与估计不同。每次请求的事件记录估算方法和输出预留。存在终态用量时按实际记账。缺少用量时保留该次预留。实际回执超过总预算时记录差额并停止后续工具。

V2 配置保留最近工具结果的较长预览，并缩短有产物可回读的早期结果。完整工具事实仍在事件账本，签名 assistant 块继续原样回放。任务上下文补充当前版本最近的真实验收结果，并记录它对应的快照。验收通过后把结束提示放在历史结果之后。工具次数用完时，模型请求保留历史工具定义并停用新工具调用。

首次 Flash 实跑尝试同一文件的三处编辑，旧工具拒绝。模型拆开写入后触发 SHA-256 冲突。现在一次调用可提交同一文件的多个唯一、互不重叠片段，使用同一个原始 SHA-256 并合并为一次文件写入。成功响应返回新 SHA-256，重叠或冲突按原路径校验。 [Flash 旧工具实跑](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-before-group-edit.json)

## 验证与结果

修复前，相同初始树与预算下关闭思考仍越界 3,415 token。再将输入字节上限从 110,000 调到 32,000，实际用量降至 123,581 token，但模型耗尽 24 次工具调用，三个试跑均无文件改动。 [三组对照与独立验收入口](release-baseline.md#验证与结果)

请求准入接入后，V4 Pro 的 V1 对照和 V2 的两种思考模式均保持在 130,000 总预算内。三个运行都没有产出补丁。V1 对照包含一次超时，账本保留了 36,995 token 预留。 [V1 对照](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/v4-pro-v1-disabled.json) · [V2 关闭思考](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/v4-pro-v2-disabled.json) · [V2 开启思考](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/v4-pro-v2-enabled.json)

合并编辑后的 Flash 完整修改两份文件，公开和独立 Cargo 测试通过。首次 Run 用满 24 次工具，终局是预算耗尽。随后同一 Task 恢复，只发出一次模型请求、执行零工具，沿用同一快照的验收记录并结束。 [写入与首次验收](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-after-group-edit.json) · [恢复终局](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-resumed-closure.json)

最终校准构建的 Flash 复验用到 127,798 token，修改了解析实现并通过公开 Cargo 检查，文档仍待修改。在剩余 2,202 token 时，估计必需输入要 3,464，核心在发出下一请求前停止。保留了首轮失败、同 Task 恢复成功与从初始树启动的新 Run 的结果。单次 Run 稳定通过独立验收仍是此任务的待验项。 [最终校准复验](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-calibrated.json)

首次校准构建在 macOS arm64 上通过格式检查、Clippy、Rust 1.95 和 1.89 各 47 个锁定测试、20 个 Fake 评估和七个签名恢复夹具。确定性测试覆盖发送前预算不足、缩减输出预留、缺失用量结算、用量超出时停止、写入前拒绝重叠片段、并列片段单次写入和结束轮停用新工具。 [回归回执](evidence/0013-verification.json)

[JG-0009 候选构建](README.md#读改验与模型适配) 上使用 Flash Messages V2，从相同初始树、预算和独立 Cargo 验收器启动两个新 Run。首个 Run 先验失败后主动修改解析与 API 文档，以 17 个请求、124,138 token 完成，独立验收通过，有效工具 17/18。第二个 Run 以 18 个请求、128,559 token 耗尽预算，只修改了解析文件，有效工具 19/21。两次均无用量超额或误报完成。 [两次 Run 的逐轮用量与工件索引](evidence/0013-flash-single-run-repeat.json)

第二次 Run 对 `src/lib.rs` 两次提供了无效长度的 SHA-256。工具安全拒绝，后续回到读取与搜索。剩余 1,441 token 时，必需上下文估算为 3,316。下一轮对照优先验证如何让模型可靠引用文件读取的摘要，并压缩失败后的重读成本。保持 130,000 总预算、独立行为验收及两个文件的改动范围不变，用相同初始树报告单 Run 通过率。

### 文件版本编号候选

`--profile deepseek-flash-messages-v3` 向 Flash Messages 提供 `edit_file`。模型提交一个路径、该路径最近观测到的 `version_id`，以及若干互不重叠的原文和替换文本。编号来自 Task 的账本位置。核心从成功读取或成功编辑查回原始完整摘要。一次已知编辑使旧编号过期时，模型得到新编号并可以明确重试。当前文件若被用户改过，完整摘要检查继续拦截写入。原始模型调用和转换后核定的文件效果一起记账。旧事件可以正常读取，缺少结构化读取摘要的记录需要重新读取文件。

V3 的源码投影显示短编号和预览，大段源码读取结果与命令日志仍保存为工件。完整呈现的小型验收输出只在模型回合保留内联内容，避免再次打开同样的日志。长验收输出仍提供工件入口。V1、V2 沿用原有工具结构和回放呈现。

首版候选三个合成任务通过。四次 `semver` 对照中 V2、V3 各 0/2。首版 V3 一次在打开工件 13 次后耗尽预算，另一次成功修改了解析文件，随后因复用旧读取编号并触发 SHA-256 冲突而停止。当前实现增加了成功编辑的新编号、已知旧编号的修复反馈和上述工件投影。

当前候选以同一个二进制交替运行两次 V2、两次 V3。初始树、130,000 token、24 次工具配额及独立 Cargo 验收一致。

| 策略 | 单 Run 通过 | 已知 token | 源码读取 / 工件读取 |
| --- | ---: | --- | ---: |
| V2 | 1/2 | 125,223 / 127,714 | 19 / 4 |
| V3 | 0/2 | 123,487 / 127,323 | 34 / 0 |

V3 第一次在 75,095 token 时首次写入，随后按反馈把旧编号改为 19 并成功写入同一文件。用满工具配额时文档仍待修改。第二次在首次写入前耗尽预算。四次均无 token 超额、无误报完成。V3 保留显式选择。下一轮要验证削减同一文件的重叠读取和回合积累，继续按完整任务及同预算验收。 [同构建对照与逐轮回执](evidence/0013-flash-version-tool-comparison.json)

同一候选的三个 DeepSeek 官方 Messages 小任务全部通过，均实际使用 `edit_file`。在真实写入后注入结果提交失败，同一 Task 恢复后只对账一次，原编辑只启动一次，并通过独立验收。回环测试还验证了跨路径编号拒绝、已知旧编号修复和外部并发编辑冲突。 [读改验回执](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-version-tool-live.json) · [真实恢复回执](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-version-tool-recovery.json)

macOS arm64 上格式检查、锁定 Clippy、Rust 1.95.0 和 1.89.0 各 52 个锁定测试均通过。Fake 20/20，四个离线中断场景均恢复，七个签名 Messages 恢复夹具通过。

### 源码视图候选

上一轮的两次 V3 运行请求了 3,556 行源码，按文件路径和行号去重后为 1,654 行。首次 `--profile deepseek-flash-messages-v4` 将已读源码全部移到 `source_view`。同构建对照各跑两次，V4 的已知用量为 87,639 和 112,038，V3 为 126,375 和 125,499。四次都未通过。V4 两次均用满 24 次工具配额，分别读取源码 21 次和 19 次。

第二版 V4 保留最新工具批次的源码行，使用 8 KiB 的批次正文限额。旧结果按路径、完整文件摘要和行号合并为视图，补充未内联的行。视图最多显示八个版本，每文件正文至多 7 KiB、总正文至多 14 KiB，截断时按完整行保留。成功写入开始采用新版本。缺少一致前后快照的命令形成历史边界。摘要和编号仍来自账本，源码观察的原始结果和原生工具调用配对均保留。由实际 HTTP 请求验证文本只在对应投影呈现。

同一二进制、初始树、130,000 token 和 24 次工具配额下，交替运行的第二版 V4 通过 2/2，V3 通过 0/2。V4 两次分别用 119,560 和 111,269 token，各读取源码 9 次。两次均先复现失败，再修改限定的两个文件并通过独立 Cargo 验收。V3 两次用 125,237 和 127,235 token，合计读取源码 30 次。追加一次完全相同条件的 V4 复验，读取源码 16 次，在启动写入之前耗尽预算。最终 V4 单 Run 通过 2/3，五次均无预算超额或误报完成。候选继续显式选择。剩余工作是缩短首次有效编辑之前的读取和搜索，保留完整任务及预算。 [同构建结果与逐轮回执](evidence/0013-flash-source-view-comparison.json)

本轮逐份核对了两个成功补丁的三个公开 `parse` 方法说明，并用产物编译探针核对 `Version::parse("v1")` 仍被拒绝。前一轮一个 V2 补丁曾在说明中把 `v1` 误写成有效的完整版本。原 Cargo 与改动范围检查未覆盖该文案。评估现已独立检查三个方法各自有前缀说明，文字的语义准确性继续由补丁审阅核对。

最终 V4 的三个官方 Messages 小任务全部通过。真实写后中断恢复保留了同一执行 ID，原 `edit_file` 只启动一次且对账一次。macOS arm64 的两套锁定工具链各通过 54 项测试，格式检查、Clippy、Fake 20/20 及七个签名恢复夹具通过。 [官方读改验](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-source-view-live.json) · [真实恢复](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-source-view-recovery.json) · [回归结果](evidence/0013-flash-source-view-verification.json)

### 探索回放候选

V4 的追加失败样本在第 13 次请求回放 35,106 字节，首次写入仍未启动。V5 只省略距最新至少六次工具交换、全部已经成功结算的只读探索批次。混合批次、失败、已签名回合和恢复范围成组保留，源码视图和版本编号仍依据账本。当前 Run 在最近一次有副作用意图之后累计六次成功探索且验收仍缺证据时，末尾提示剩余 token 与工具次数。提示使用当前 Run 的记录，既支持读到足够代码后编辑，也允许继续读取具体缺失信息。

同构建、同初始树及原预算各跑两次。V5 的首次成功编辑分别在 57,783 和 71,461 token，V4 是 101,641 token 和一次始终未写入。V5 一次通过自动 Cargo 与三处文档存在性检查，但 `VersionReq::parse` 说明错误地允许前缀在操作符前。编译探针确认 `>=v1.2` 成功而 `v>=1.2` 失败，该样本计为语义验收失败。两组均未在这一小批次产生经过语义审阅的完整通过。 [逐轮及文档审阅回执](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-discovery-evaluation.json)

同一任务新增显式文档验收项，把三处说明与行为验证一起绑定最终快照。它核对说明是否附在三个方法上，补丁审阅继续核对文案语义。探索候选的两次 V5 均完成限定的两个修改并通过独立 Cargo 与文档审阅。一次以 118,096 token 在单 Run 完成。另一次用到 126,950 token，两个检查均在最终快照通过，余 3,050 token 无法容纳估计需 3,739 token 的常规结束请求。该组单次 V4 对照在行为检查失败后耗尽预算。 [双验收试验回执](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-discovery-evaluation.json)

### 紧凑收尾

常规历史已经缩短、当前验收齐全且无恢复批次时，预算准入可改用无工具定义和无历史回合的任务事实请求。模型必须给出结构化结束或待输入，意外返回的工具调用会被拒绝。结束仍走原有快照复核。持久化的 `model_started.completion_only` 标识该路径。

真实恢复使用上一轮双验收任务的状态副本。最终构建在 1,800 token 上限内提交一次紧凑请求，实际计量 766 token，未执行工具，原 Task 在相同快照上由 `BudgetExhausted` 转为 `Completed`。两次从初始树运行最终构建的双验收任务也通过，使用 115,181 和 82,109 token。它们通过常规结束请求，两项 CLI 验收匹配最终快照，仓库外 Cargo 和三处文档语义审阅通过。 [真实紧凑恢复](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-compact-finish-resume.json) · [两次单 Run 及验收快照](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-discovery-evaluation.json)

最终构建在 macOS arm64 上的两套锁定 Rust 工具链各通过 56 项测试。格式检查、Clippy、Fake 20/20、七个签名夹具、三个 DeepSeek 官方读改验任务及官方写后恢复均通过。V5 继续通过显式策略选择。 [最终构建回归](evidence/0013-flash-compact-finish-verification.json)

对照实跑中，V4 的两次工具有效数均为 21/21，V5 分别为 24/24 和 16/16。两组都没有通过全部验收，说明工具格式有效只覆盖了一部分任务推进情况。加入独立文档验收后，最终 V5 的两次通过样本分别是 18/19 和 15/16，有效调用统计包含实际执行并复现失败的验收命令。当前构建在第二个公开项目的四项验收也通过 2/2。固定回环测试覆盖输入字节超限、预算不足、无用量和服务用量超额，并在 macOS 和 Linux aarch64 通过。 [逐轮对照](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0013-context-token-budget/evidence/flash-discovery-evaluation.json) · [第二个公开项目](second-public-rust-project.md) · [Linux 验收](evidence/0011-linux-aarch64-runtime.json)
