# JG-0192 预算降级时保留证据与交付机会

[任务索引](../README.md)

## 背景与原因

JG-0191 的同题运行把两处失败落到了实际账本。GPT 在工作树验收通过后收到无证据的收尾
请求，无法根据源码撰写结论。Flash 的输入降级丢掉已读事实，促成重复探索，最后无法负担收尾。
原搜索任务中，GPT 没有足够的余额从可选检索再走到有效编辑，Flash 在已完成实现后还缺回归
和工具说明。这四处现象都需要按下一动作的必需证据和后续请求成本来作取舍。
[只读失败账本](../JG-0191-desktop-and-jiguang-review/README.md#同题结果) · [原搜索任务](../JG-0189-frozen-search-rerun/README.md)

## 目标与验收

- [x] 重放 GPT 的收尾快照。保留工作区内当前版本的短源码证据和检查结论，仍禁止工具。
  终审规则继续以原任务要求和证据为准。
- [x] 重放 Flash 的压缩快照。优先保留最近一次有效观察和明确的省略信息。
- [ ] 核对 Flash 首次写入和交付阶段在只够一次请求时如何取舍可选补读。合法的新范围和同版本
  补读仍须可用。
- [x] 重放 JG-0190 的聚焦回归修复。在有目标版本与编辑证据的情况下，按至少还需一次
  修复请求的成本处理可选检索。新增拒绝信息需要可区分工具类型、范围和版本校验失败，
  并保持原有的路径、工作区及签名前缀约束。
- [x] 以同一份候选构建和同一套独立验收跑 GPT-6.2 Sol、DeepSeek Flash 及 GLM-5.4。
  用现有的搜索和分页桌面档案评分，记录完整交付、回归质量、实际用量和停止原因。

## 过程与取舍

在 `run/request.rs` 保留原始工具历史的视图。`context.rs` 裁掉历史消息后，仍可以从原
记录提取最多 2 KiB 的完整编号行。优先保留近期搜索在同版本读结果中实际命中的位置及邻近行，
其余优先最近文件。遇到结果不确定或缺少前后一致工作区快照的命令，停止回看该结果之前的文件版本。
无工具收尾沿用同一源码视图，签名前缀连接沿用自身的回放规则。

在聚焦回归修复可编辑且已读到目标版本时，以至少两次输入、一次可选补读回复和一次编辑回复
作为开放补读的预算门槛。预检使用现有的输入估算及回执校准。未开放补读时，工具表和运行时验证
同步收紧。在开放时，同目录补读、必要范围和版本校验仍适用。工具类型、路径和范围拒绝分别提示，
拒绝消息只记录规则。旧账本中被拒工具的参数仍无法确定。

对于登记回归中出现的「没有任务」错误，只在看到附近的 Fake CLI 启动和缺失显式验收参数时
提供短提示，要求先校验启动结果、登记验收并匹配 Fake 脚本的 `verify`，再解析 JSONL。

## 离线验证

| 快照 | 原请求 | 候选请求 |
| --- | --- | --- |
| GPT 收尾，余 8,860 token | 无源码、无工具 | 保留两个版本化片段，含 `diagnostic_repair.rs` 第 1441 行，仍无工具 |
| Flash 首次缩短，余 8,142 token | 无源码 | 保留两份已读文档，输入与输出合计预留 8,142 |
| Flash 终态，余 2,343 token | 无法送模 | 仍无法送模，改善目标是前一轮的信息保留 |
| GPT 回归修复，余 8,525 token | 允许 `read_file`、`search` 和 `edit_file` | 一次或两次剩余请求均只开放目标编辑，保留启动诊断，预留 4,515 输入和 4,010 输出 |

离线重放使用协议序列化器及本地回复，不调用外部模型。Flash 的精确历史回放可以读取原本机
私有回放存储，证据仅归档运行事实和行覆盖。候选通过 282 项 Rust 测试、格式检查、严格 Clippy、
20 项 Fake 任务及 8 项 Messages 签名前缀恢复场景。离线验收使用独立 Cargo 目标目录，以隔离
共享目标缓存中的旧构建产物。
[重放程序](evidence/replay_review.py) · [前后请求对照](evidence/replay.json)
· [Fake 评估](evidence/fake.json) · [签名前缀恢复](evidence/prefix-recovery.json)

## 实测设置

同一 CLI 构建使用原版搜索、分页输入及独立评分。各模型每题 26,000 任务 token，工具和
时间额度按原归档设置。原桌面答复和补丁直接复用。只有完整通过独立检查的候选才进入故障注入评分。
[运行器](evidence/run_matrix.py)

## 实测结果

冻结构建来自 `6c50183`，三种模型各两题、各一次冷启动。累计实报 119,619 token。
[构建和归档摘要](evidence/candidate/manifest.json) · [独立评分和运行统计](evidence/candidate/matrix.json)

| 模型 | 长行搜索 | 事件分页 | 实报 token |
| --- | --- | --- | ---: |
| GPT-6.2 Sol | 补丁独立 6/6，终审预检耗尽额度，故障注入 0/3 | 补丁独立 6/6，终审预检耗尽额度，故障注入 0/1 | 43,886 |
| DeepSeek Flash | 首写前一次输出触顶，之后请求用户确认本地源码，无补丁 | 公开和保留行为通过，缺可运行的回归，独立 2/6 | 38,340 |
| GLM-5.4 | 反复读取相同结果、无补丁，在独立范围门槛停止 | 有部分改动，缺规定文件，在独立范围门槛停止 | 37,393 |

GPT 搜索这次交付了说明和可运行回归，独立评分比 JG-0189 的搜索样本提高。检查通过后，修订
版的回归仍漏掉原基准的短行空格、首次匹配和长字面量字节上限。分页回归把两次执行建在不同
Task，未检出只对同一 Task 首个 Run 生效的筛选错误。两份外部补丁可验收，吉光各自的终态
仍是 `BudgetExhausted`。 [搜索补丁](evidence/candidate/openai-search/candidate.diff)
· [分页补丁](evidence/candidate/openai-events/candidate.diff) · [搜索故障注入](evidence/search-mutation.json)
· [分页故障注入](evidence/paging-mutation.json) · [分页注入程序](evidence/paging_mutation.py)

Flash 搜索的第二个请求实耗 9,244 token，其中输出触及 6,000。该位置离线重放的下一条请求
包含 `tools.rs` 的同版本 396–470、655–674 行，只允许编辑和请求外部输入。Flash 实测仍
要求用户确认已发的 396–462 行，并询问 380–400 行。分页从独立行为通过进展到回归落盘，
之后依次暴露 `predicates`、`assert_cmd`、`rusqlite` 均未在该测试 crate 声明。
[搜索停止账本](evidence/candidate/deepseek-search/events.jsonl) · [输出截断后的重放](evidence/flash-truncated-actual-replay.json)
· [分页账本](evidence/candidate/deepseek-events/events.jsonl)

以原余额重放四条主要终态。GPT 搜索余 5,846 时，显式只剩一次请求可以发送含完整 diff 和
五项验收证据的决策请求。保留原剩余请求数时，预检停在较贵的局部修复终审。
GPT 分页、Flash 分页和 GLM 分页均仍不足以发送下一条。 [终态重放](evidence/terminal-replays.json)

补充修正让超预算的局部修复终审改试完整 diff 决策。只有完整文本 diff 可用、且无待核对的命名
文件时才允许切换。用同一个搜索终态、26 次剩余请求和 5,846 原余额重放，原本未送模，修正后
预留 4,569 输入和 1,277 输出，发送了 8,212 字节的完整 diff 与五项检查结论，保持无工具。
本地回放只验证请求和反馈协议。 [完整 diff 兜底重放](evidence/verified-search-closeout-replay.json)

已复用 Antigravity、ZCode 的原补丁、答复和独立证据。Antigravity 两题独立均为 6/6，
并检出上述搜索三类和分页一类故障。当前候选在这组对照上仍有差距。
[原桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)
· [分页故障反例](../JG-0179-complete-cold-matrix/README.md)
· [后续交付验证](../JG-0193-action-and-regression-quality/README.md)
