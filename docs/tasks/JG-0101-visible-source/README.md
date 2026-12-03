# JG-0101 恢复当前请求裁掉的源码并复核首写

[任务索引](../README.md) · [前轮证据](../JG-0100-retained-source/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

Flash V17 能读到实际需要的实现，随后仍按完整账本拒绝模型从当前消息里看不到的源码。GPT V8 在输出受限的回合得到了可用于输入预算校准的用量，本轮在原检查点验证后续能否推进回归修复。

- [x] Flash 按实际发送的版本化源码视图判断重复读取，允许一次受限补回被裁掉的完整行。
- [x] 用旧官方回复对照本地回放，确认原来被拒的读取能变成带真实文件版本的源码观察。
- [x] 对 Flash V18 与 GPT V8 分别做原题续作和原独立评分，保存可检查的实际补丁。
- [x] 在真实首写的检查点验证早期编译诊断到达下一次模型请求。
- [ ] 两款模型从干净树完成两道原题，并通过与冻结桌面结果同口径的独立验收。

## 实现

Flash V18 只从最终选中的 `ModelRequest` 提取版本化源码覆盖，不从未入选的候选请求或整份账本推断模型当前可见范围。首写阶段继续优先接受实际编辑。已读源码如果被压缩移除，可以用受限读取恢复。工具重新从工作区读取，同一 Run 内已补回的完整行会被记录，避免反复补回。逻辑沿用文件版本和验收工具预留，并指出当前源码重点，便于先落实一个局部生产改动。

本地回放使用上轮官方第 94 个事件对应的模型提议。初次请求里只有 `commands.rs` 有可编辑源码。V18 接受 `inspection.rs` 第 1–40 行的补读，下一次请求带回实际版本编号 16，并保留另外两个可见文件。回放只使用本地协议夹具和合成用量。 [回放工具](evidence/restore_checkpoint.py) · [补回前后投影](evidence/restored-source-projection.json)

## 官方续跑

| 路径 | 新增已知用量 | 实际写入与独立验收 |
| --- | ---: | --- |
| DeepSeek Flash V18 · 事件分页 | 26,407 token，4 请求，累计 155,417 | 第二个请求首次写入 `main.rs`，添加 `--run-id` 和 `--limit`。后续读取和搜索耗尽额度，命令分派、存储与回归尚未补齐。独立评分因缺少必改文件而未运行完整检查。 |
| GPT‑6.2 Sol V8 · 长行搜索 | 12,538 token，3 请求，累计 98,542 | 首个请求修复回归的 Fake 脚本格式，并显式传入工作区和数据目录。执行回归时，脚本因缺少登记的 `check-1` 验证而进入 `Blocked`。独立评分通过公开行为、编译和格式，独立行为、严格质量和登记回归仍失败。 |

本轮实际新增 **38,945 token**。两路使用原任务和原独立评分器，属于既有检查点追加执行。未作为从干净树的成绩计入比较。桌面样本与 GLM 样本继续复用已有存档。 [Flash 回执](evidence/flash/receipt.json) · [Flash 补丁](evidence/flash/candidate.diff) · [GPT 回执](evidence/gpt/receipt.json) · [GPT 补丁](evidence/gpt/candidate.diff)

GPT 未触发新的 `receipt_calibrated`，这一轮首请求以标准预留发送并执行了编辑。定向回归失败后的两轮持有不同的请求模式，剩余额度仍被输入预检拦住。在独立诊断目录用候选二进制复现了这个嵌套用例。原 Fake 脚本顺序触发 `Blocked`，补上 `verify check-1` 后内层任务完成。SQLite 工件目录没有可扫描的 JSONL，`status --events` 可正常返回搜索结果。两份探针都得到含目标字样的 511 字节预览。该探针不改变评估源码，不能替代登记回归或独立评分。 [探针脚本](evidence/probe_search_fixture.py) · [诊断结果](evidence/gpt-search-fixture-probe.json)

Flash 首个官方回复提出重读 `main.rs` 的第 1–120 行。账本里已有这段源码，V18 选中范围后实际读取第 1–96 行。下一回合用此次读的版本号 16 提交编辑，首写发生在本次续作累计 12,683 token 时。 [模型实际工具提议](evidence/flash-returned-actions.json)

## 首写后立即验证

官方首写样本在修改已有 Rust 源码后连续读取和搜索，尚无编译回执。随后在提交版本加上一次首写编译检查。只有任务已登记无文件触发条件的 `compile`，且工具额度允许保留剩余验收时才启用。已在本任务修订的首写之后执行过该检查时跳过。最终验收仍核对当前工作区快照。

在这份真实 Flash 补丁的隔离续作中，运行时先用登记命令执行编译，再将 `E0027` 以及缺少的 `run_id`、`limit` 字段送入第一条模型请求。此回放只调用本地协议夹具，没有修改候选或增加官方用量。请求体积是 29,705 字节，后续仍有压缩局部编译诊断及源码的空间。 [首写编译诊断](evidence/first-write-compile-projection.json)

ZCode 原复盘区分了账本重复与实际提示重复。Antigravity 原复盘建议尽早暴露写后质量故障。本轮首次产出的 Flash 补丁支持继续沿这两个方向验证长程交付。尚无两款候选整题独立通过的证据。 [ZCode 原复盘](../JG-0073-blind-self-development/evidence/discussion-zcode.md) · [Antigravity 原复盘](../JG-0073-blind-self-development/evidence/discussion-antigravity.md)

## 可复现验证

官方续跑使用 [检查点脚本](../JG-0098-checkpoint-context/evidence/continue_checkpoint.py) 的 `gpt-metered` 和 `flash-visible` 两条配置。GPT 采用前轮已封存且已包含回执修正的构建，Flash 采用本轮首写恢复构建。首次编译校验是 Flash 官方样本结束后才加入的改动，随后使用原样本的账本与工作区离线复验。

本地回放分别使用 `restore_checkpoint.py --check restore` 与 `--check compile`。前者指向 V17 写前检查点，后者指向本轮 V18 首写后检查点。运行前核对对应补丁及账本，回放不影响原工作树。

格式、严格 Clippy、174 项 Rust 测试、固定离线任务 20/20、写后恢复 4/4、签名前缀夹具 8/8 通过。
