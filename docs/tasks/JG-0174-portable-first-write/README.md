# JG-0174 复用局部首写和真实验收证据

[任务索引](../README.md) · [上轮编译修复](../JG-0173-closed-loop-repairs/README.md)

## 背景

GLM 在长行搜索题已经观察到调用点，仍反复读取，直到用完本地任务预算。此前从失败断言定位函数定义的路径只用于 GPT 和 Flash。另一个 Flash 分页续作已经实现主要行为并通过编译，严格 Clippy 仍报告九个参数超过上限。需要先取得当前检查证据，直接进入受限的签名修复。

## 验收

- [x] 用旧账本复跑 GLM 首写请求，确认调用点和定义来自同一未变快照，并向真实 GLM 发一次有上限的请求。记录实现是否通过公开和留出行为检查。
- [x] 在已编译的 Flash 分页候选上顺序检查行为和质量，确认签名修复同时提交定义和调用方并通过严格质量。
- [x] 使用已归档的 Flash 回归创建检查点，核对请求中真实 CLI 的结构化 Task ID、Run ID 和续作方式。用 Fake 实际执行同任务的两次运行。
- [ ] 完成 Flash 分页回归与机器复核。GLM 的工具说明和回归待完成。用冻结构建执行三模型同题冷启动，并复用桌面基准。

## 过程与取舍

- Baseline 通过同一证据门槛使用首写路径。必须能从当前的失败断言和已观察的调用中确认唯一函数，运行时补读后一起发送当前版本的定义和调用点。工具沿用既有的版本校验，局部路径只用于无签名前缀的请求。
- Flash 在编译和行为已有当前通过证据、还有待写回归时，先校验该版本的严格质量。质量判定以当前工作区的检查结果为准。已观察到的具体签名 lint 进入现有的定义与调用方修复路径。
- CLI 回归指引加入了可实际运行的接口。Task ID 取自 `status --json`，Run ID 取自 `status --events` 中的 `run_started` 行。同一个 Task 的第二次运行使用 `resume`，且需要让先前验收失效。示例说明了任务级事件的空 Run ID。

## 验证与结果

### GLM 长行搜索

用旧模型账本的第 23 条已结算工具结果恢复，保留之前实报的 10,828 token 和原任务余量。离线回放中，请求体从 13,741 缩到 9,641 字节，输入预留从 4,843 降到 3,475 token。新构建自行搜索并补读定义，真实 GLM 用一次请求落盘。公开行为、独立留出、编译、格式和严格质量通过。工具说明和回归文件仍待补齐，正式整题评分未通过。 [真实账本与候选](evidence/glm-search/events.jsonl) · [独立行为](evidence/glm-search/holdout.log)

### Flash 分页

局部续作在 16 token 的预算下完成行为、质量和必需的源码读取，实际模型用量为 0。下一次请求修复了九参数 lint，将相关输入聚合并同步更新调用方。该快照通过了行为、编译、格式和严格质量，仅缺集成回归。

Flash 随后写出三个测试，因从普通命令输出解析 JSON Run ID 而失败。测试中两次 `run` 还会新建两个 Task。再次定向修补返回空的编辑列表。最终候选保有通过的公开行为、独立行为和编译，格式、质量及新增回归仍未通过。新增的 CLI 指引已在原回归创建快照的编码请求中验证，占用额外 568 字节。Fake 运行也证实了指引里的 Task ID、两条 `run_started`、续作关系及空 Run ID。 [验收与回归账本](evidence/flash-paging/events.jsonl) · [独立评分](evidence/flash-paging/grade.json) · [离线回放](evidence/replay.json) · [CLI 指引实测](evidence/fixture-contract.json)

本轮 4 次真实请求共 **16,920 token**，GLM-5.4 为 4,561，DeepSeek Flash 为 12,359。GPT-6.2 Sol 沿用上一轮的独立 6/6 结果。最终构建通过 267 项 Rust 测试、格式检查、严格 Clippy、20 道 Fake 任务和 8 个 Messages 签名前缀场景。 [实报用量](evidence/live.json)

Antigravity 及 ZCode 继续使用原题面、已捕获答复、补丁和独立评分。ZCode 的窗口查询仍返回 0，临时项目待在界面核对后清理。 [桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

[JG-0175](../JG-0175-finish-recorded-candidates/README.md) 记录在这些快照上完成的分页回归、机器终审和 GLM 剩余预算复验。
