# JG-0056 分阶段交付的真实对照

[任务索引](../README.md) · [长程任务与独立评分](../JG-0040-long-self-development-evaluation/README.md) ·
[Flash 编辑提示对照](../JG-0055-versioned-edit-checkpoint/README.md)

## 背景与验收

Flash 此前有首写前停滞和写入后仍缺兼容性验收的完整运行。本轮要确认分阶段指导
能否推进实际交付，同时保留 GPT 的表现。固定目标仍是完整的 `status --checks`，
覆盖文本和 JSON、当前及失效证据、旧命令行为、回归测试、工程验收和保留用例。

- [x] 用相同初始树、正式模型、最多三个 Run 的总预算执行整题，按同一独立评分器判定。
- [x] 比较一次提供阶段、按真实验证回执推进指导、阶段间使用新任务上下文。
- [x] 核对实际送给模型的阶段、最终快照及独立评分，保留所有失败样本。
- [x] 在 Flash 最新工程失败断点比较原任务和定向收尾。记录真实请求及修改结果。

## 对照方法

所有工作区从 `56ac7e3` 的同一树开始。主线构建来自 `8b3d0fd`，使用官方
GPT‑6.2 Sol / Responses V2 与 DeepSeek Flash / Messages V7 思考开启。
每 Run 均为 225,000 tokens、40 步和 60 工具调用。模型原有工具授权由 CLI 执行。
最后仍通过原来的外置行为、兼容性、保留用例和工程评分。

| 方法 | 实验变量 |
| --- | --- |
| 常规整题 | 同一原始任务及验收，使用 CLI 自动续跑 |
| 静态三阶段 | 用现有 `resume --input` 一次提供相同的三段实施指导 |
| 按验证证据推进 | 隔离构建从已结算的登记验收选择下一段指导，同一 Task 继续运行 |
| 分任务串行 | 三个阶段最多各用一个 Run，共用一个 Git 工作区。每次交接核对前一阶段终局和后一阶段起点。最后一个任务登记三项完整验收 |

阶段指导使用同一份[规则](evidence/phases.json)。动态构建只按同一任务修订、精确登记命令、
有匹配前后快照及零退出码的真实回执推进。其中曾经通过的检查用于阶段进度。
最终完成仍要求所有检查适用于当前快照。分任务串行的三阶段文本在[试验运行器](evidence/staged_tasks.py)
中由原任务内容生成。最后的共同评分器检查完整补丁和新增回归测试。

## 已观察到的整题结果

| 方法 | GPT‑6.2 Sol 独立交付 / 已知 tokens | DeepSeek Flash 独立交付 / 已知 tokens |
| --- | --- | --- |
| 常规整题 | 1/1 · 370,674 | 1/2 · 440,189、663,163 |
| 静态三阶段 | 2/2 · 291,044、408,070 | 0/1 · 657,063 |
| 按验证证据推进 | 1/1 · 420,623 | 0/1 · 662,073 |
| 分任务串行 | 1/1 · 345,389 | 0/2 · 437,034、221,570 |
| 分任务串行加兼容性探测 | — | 0/1 · 221,484，止于行为阶段 |

[整题逐次回执](evidence/live-receipts.json) · [各阶段及独立评分](evidence/staged-receipts.json)

常规 Flash 的成功补丁实测两 Run、32 次模型请求，五个允许范围内的文件有变动。
保留包括三个新增回归测试的[通过补丁](evidence/flash-full-control.diff)。另一例常规
Flash 编写了代码且行为通过，独立兼容性仍失败。当前常规 Flash 在此题通过率为 1/2。

动态 Flash 的 28 份可重建请求均与原账本编码长度一致。阶段 1、2、3 分别观测到
16、10、2 份。兼容性最初报告 `status --checks --after 1` 错误返回 0，随后复验通过。
模型又做了格式修正，原兼容性回执随修改失效。工程检查最终报告 Clippy
`too_many_arguments (8/7)`。独立行为、兼容性和保留用例仍通过，工程验收失败。
该工作区已冻结成[工程失败补丁](evidence/quality-checkpoint.diff)。
GPT 动态组的 20 份匹配请求覆盖三个阶段及最终快照核对。
[Flash 请求计数](evidence/phase-requests-deepseek.json) · [GPT 请求计数](evidence/phase-requests-openai.json)

## 兼容性断点

普通分任务的第一个 Flash 样本通过行为阶段。兼容性阶段耗用 220,705 tokens，18 次
请求，未执行该检查或写入。阶段前后工作区指纹相同，保存精确的
[阶段补丁](evidence/behavior-checkpoint.diff)和[回执](evidence/behavior-checkpoint.json)。
在两个新工作区恢复其指纹，只切换是否在官方模型接手前调用一次已登记的真实兼容性检查。
探测通过现有 Fake 运行记录到同一 Task，模型仍负责代码修改和最终验证。
第一次自动探测确认兼容性失败。随后两个样本均在第二阶段通过兼容性。
两组兼容性各用 17 次官方请求，耗用 198,302 和 194,814 tokens。两组随后都耗尽
交付阶段预算，最终补丁摘要完全一致。独立评分拒绝补丁，因为没有新增可执行回归测试。
在此断点，一次工具探测可提供可核实的失败诊断，未转化为独立交付收益。
[断点逐次回执](evidence/compatibility-receipts.json)

## 工程断点和版本号

用已冻结的动态 Flash 补丁重新种下成功的行为、兼容性及失败的工程验收，两组初始指纹一致。
单 Run 上限 65,000 tokens。定向组在起始输入标明 Clippy 报告的真实失败，并要求读取签名与调用者。
对照用 6 次请求、60,722 tokens，定向组用 5 次请求、59,049 tokens。两组都耗尽预算，
未产生有效写入，独立评分仍停在工程验收。[种子诊断](evidence/quality-checkpoint.json) ·
[定向输入](evidence/quality-input.txt) · [逐次回执](evidence/quality-receipts.json)

定向组实际发出一次 `edit_file`，因版本号不属于该路径而被拒绝。请求重建给出更具体的原因。
读取 `inspection.rs` 后的请求序号 89 为 53,763 字节，可见对应版本 16。
尝试编辑前的请求序号 108 为 15,287 字节，裁掉了 21 条工具交换，文件片段及版本 16
均已消失。模型随后传入 14，该编号对应一条验收回执。两个重建的编码长度都与账本一致。
[版本号与实际可见性](evidence/version-rejection.json)

## 采用和复现

一次提供阶段说明的两次 GPT 成本分别低于和高于常规样本。Flash 阶段候选也尚未提高
整题通过率，继续保留为隔离评估。下一项先验证输入收缩时保留最近的相关源码和对应版本号，
覆盖缺失回执时的精确补读和拒绝原因，并用这份冻结的工程断点、完整任务和公开题检验。
所有结果仍以最后一次修改后的当前快照及四项独立评分为准。见后续
[JG-0057 诊断源码和验收续跑对照](../JG-0057-diagnostic-source-retention/README.md)。

普通对照和静态阶段用 JG-0040 的 `benchmark.py live --argument-diagnostics`。
静态阶段加 `--resume-input-file` 指向[指导文本](evidence/static-input.txt)。
动态阶段在 `8b3d0fd` 上应用[隔离候选](evidence/phase-projection.diff)，输入改为
[阶段清单](evidence/phase-input.txt)。精确回放再应用[回放补丁](evidence/trace-projection.diff)，
构建 `jiguang-platform` 的 `trace_request_visibility` 示例，然后使用
[计数脚本](evidence/trace_stages.py)。完整请求和私有回放保存在本地试验目录。

分任务串行通过[运行器](evidence/staged_tasks.py)执行，兼容性探测用
`--probe-compatibility`。[固定断点运行器](evidence/compatibility_checkpoint.py)接受
`--probe`，按同一初始指纹分别试跑。动态候选通过格式、严格 Clippy、101 项
workspace 测试、20 项离线评估和 7 项启用思考的 Messages 恢复夹具。

工程断点使用 JG-0043 的 `checkpoint.py --quality-patch`，传入上面的冻结补丁，并在两组
使用 `--max-tokens 65000 --argument-diagnostics`。定向组增加 `--resume-input-file`。
通过 `JIGUANG_TRACE_CHECKED_REQUEST_SEQ` 指定序号 89、108，可复验真实请求的版本号差异。
