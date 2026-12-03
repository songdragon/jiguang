# JG-0102 定向消化跨文件编译错误与回归 panic

[任务索引](../README.md) · [首写结果](../JG-0101-visible-source/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

Flash 首次改了参数定义。登记编译的 `E0027` 落在同题点名、但还未改动的命令分派。GPT 回归失败后的真实读取有 4,414 字节，包括读取头。完整源码超过原 4 KiB 资格上限，被当成缺少可编辑观测，运行退到通用请求。这与预算不足是两次不同的决策。

- [x] 在同一已登记编译失败的快照上，Flash 能按编译位置读取并编辑题目点名的相关文件，编辑后立即复验。
- [x] GPT 能从完整且版本匹配的长回归源码恢复，继续送入实际子进程诊断、原目标和工作样例。
- [x] 两条官方原题续跑保存实际补丁，并使用原独立评分。
- [ ] 两款模型从干净树完成两道原题，按冻结桌面结果的同一口径比较。

## 初次验证

本地以真实检查点和本地协议夹具检查提示，本步骤没有官方调用。

| 路径 | 首次请求 |
| --- | --- |
| Flash V19 | 在调用模型之前执行登记的编译检查并读取 `commands.rs` 第 188–236 行。请求 8,482 字节，只向模型提供带目标路径约束的 `edit_file`。 |
| GPT V8 | 重读测试前 120 行，进入 29,000 字节的通用请求。 |
| GPT V9 | 从同一账本复用具名版本的完整测试源码，定向请求 14,464 字节。保留 `check-1` 的真实失败消息和已有结果读取示例。 |

[回放脚本](evidence/replay_diagnostic.py) · [Flash 投影](evidence/flash-projection.json) · [GPT V8 投影](evidence/gpt-v8-projection.json) · [GPT V9 投影](evidence/gpt-v9-projection.json)

两路用同一封存构建分别做一次官方续跑。

| 原题 | 新增已知用量 | 写入和后续失败 |
| --- | ---: | --- |
| DeepSeek Flash V19 · 事件分页 | 23,726 token，4 请求，累计 179,143 | 首个请求编辑 `commands.rs`，将新参数传入已有的 `inspection::status`。编译复验从 `E0027` 转为 `E0061`，提供被调用定义的位置。剩余请求继续探索，尚无存储改动和新增回归。 |
| GPT‑6.2 Sol V9 · 长行搜索 | 13,624 token，4 请求，累计 112,166 | 新增 Fake 步骤 `verify check-1`。嵌套任务通过，回归随后在 `.expect("durable tool_finished result")` 失败。独立评分通过公开行为、编译和格式，其他检查尚未通过。 |

[Flash 回执](evidence/flash/receipt.json) · [Flash 补丁](evidence/flash/candidate.diff) · [GPT 回执](evidence/gpt/receipt.json) · [GPT 补丁](evidence/gpt/candidate.diff)

## 连续诊断

Flash 以已登记的 `compile` 验收结果为入口，要求验收回执与当前工作区和任务修订一致。对于单处 Rust `E0027`，焦点是编译器指出的模式匹配。对于单处 `E0061`，在调用者已由本任务修改、调用和定义所在文件均被题目明确点名的前提下，将定义位置加入修复。提示保留原调用及编译诊断。编辑仍基于精确源码和版本号，随后复验已登记的检查。一条运行保留原有的两次定向修复上限。

GPT 将完整读取的资格判断与提示压缩分开。现有的读取头、摘要、相对路径和源码版本检查仍是证据要求。已登记的测试 panic 只要能定位到匹配版本的真实行，就可进入定向修复，覆盖 `assert!` 与 `.expect()` 等失败点。预算紧张时优先保留测试开头和失败调用附近的源码。当前运行内，只有回归诊断文本变化时才允许在已尝试过的同一源码位置再修一次。

## 后续官方验收

随后使用升级后的同一封存构建。从两个新的真实失败状态分别续跑，各限两次模型请求。GPT 两次查询耗尽针对该失败的同目录检查机会，提示中已保留工作用例和版本化目标。用 23,000 token 原上限扣除已用的 6,729，另起一次仅开放编辑的续作，仍沿用原题和原验收。

| 路径 | 新增已知用量 | 结果 |
| --- | ---: | --- |
| Flash V19 · 跟进 `E0061` | 14,396 token，2 请求，累计 193,539 | 编辑 `inspection.rs` 的签名与调用，复验指向 `SqliteStore::read_page` 尚未实现的 `E0599`。整题验收仍未通过。 |
| GPT V9 · 查询后完成编辑 | 6,729 + 3,350 token，3 请求，累计 122,245 | 通过 `status --events` 读取真实工件。回归、公开行为、编译、格式和严格质量均通过。吉光按登记检查报告 `Completed`，原独立行为仍失败。 |

本轮全部五段官方续跑共新增 **61,825 token**。两条任务均是预算受限的检查点续作。桌面样本与 GLM 样本沿用冻结记录。 [Flash 后续回执](evidence/flash-arity/receipt.json) · [Flash 后续补丁](evidence/flash-arity/candidate.diff) · [GPT 查询回执](evidence/gpt-panic/receipt.json) · [GPT 最终回执](evidence/gpt-panic-finish/receipt.json) · [GPT 最终补丁](evidence/gpt-panic-finish/candidate.diff)

Flash 首条 `E0061` 回复在同一个文件提交两处替换，老校验按只接受一处拒绝，第二条合并成一处后写入。提交版本让有明确编译位置的定向修复也能提交同一文件内的多处精确替换。执行前仍核对源码版本和前置内容，底层检查重叠。工作区集成测试覆盖先修调用者、再用两处替换修定义、最后实跑编译验收。此项在两段 Flash 官方样本结束后补入。 [两批编辑的替换数](evidence/flash-arity-actions.json)

GPT 最终产物的独立失败也可从原公开契约复现。另造一个 751 字节的行，把 11 字节 UTF-8 搜索词放在行尾。候选能返回 511 字节预览，但裁掉了部分搜索词。这验证了实际算法仍要把省略标记开销和匹配下界一起考虑。探针使用同一候选二进制，不改动补丁、验收脚本或盲评分用例。 [公开契约探针](evidence/probe_public_search_contract.py) · [结果](evidence/public-tail-probe.json)

## 复现和工程验证

- [官方续跑脚本](../JG-0098-checkpoint-context/evidence/continue_checkpoint.py) 提供两组检查点配置。每次会先核对原任务、检查点工作树、二进制 SHA-256 及桌面基准哈希。最后一次 GPT 按原额度余额落盘。
- [本地回放脚本](evidence/replay_diagnostic.py) 支持 `flash-arity` 和 `gpt-panic`。指向第一次续作后分别捕获 `E0061` 和回归 `.expect()`。指向第二次 GPT 查询后可核实该请求只开放编辑。 [E0061 投影](evidence/flash-arity-projection.json) · [panic 投影](evidence/gpt-panic-projection.json) · [编辑前投影](evidence/gpt-exhausted-lookup-projection.json)
- 格式、严格 Clippy、177 项 Rust 测试、固定离线任务 20/20、写后恢复 4/4、签名前缀夹具 8/8 通过。
