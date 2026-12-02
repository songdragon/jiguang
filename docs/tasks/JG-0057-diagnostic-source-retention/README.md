# JG-0057 诊断源码保留与验收续跑

[任务索引](../README.md) · [失败断点](../JG-0056-verified-delivery-phases/README.md) ·
[长程独立评判](../JG-0040-long-self-development-evaluation/README.md)

## 背景与验收

在 JG-0056 的 Flash 工程断点，最后一份可发请求丢失了 `inspection.rs` 的版本和行，
随后的编辑使用了验收回执编号。要核对保留这份上下文能否推进有效修改、真实验收和
不经人工修补的最终交付。

- [x] 从同一冻结补丁精确重建实际请求，比较保留源码、有效版本和请求预算。
- [x] 用官方 Flash 从相同指纹和干净树分别运行固定断点和完整任务。
- [x] 比较在模型接手前提供当前源码与减少旧发现回放的真实结果。
- [x] 对已通过独立评分的补丁，验证自动登记验收和同 Task 续跑，并检查最终补丁。

## 请求收缩候选

Flash V7 请求在调用前缩短历史时，尝试为当前已登记验收的 Rust 诊断保留一份有界片段。
诊断位置只匹配账本中已有的成功读取。验收回执还必须匹配任务修订、精确命令、退出码及当前
前后快照。截取范围必须包含所报告的行，保留原路径及原版本号，最多 1,600 字节正文。
随后出现的同文件写入、不确定影响或普通命令边界会阻止回填旧读取。保留前缀的协议、
待恢复回合和无工具请求沿用原请求生成。

额外片段也计入真实请求字节和 token 上限。第一版超限时本次请求永久放弃片段；
第二版在进一步缩短后重新考虑一次。如果仍超限，使用原保留内容及原准入规则。
[第一版](evidence/diagnostic-source.diff) · [第二版](evidence/per-window-restoration.diff)

| 序号 108 的固定历史 | 源码版本 16 | 编码字节 | 输出 token 预留 |
| --- | --- | ---: | ---: |
| 原请求 | 缺失 | 15,287 | 2,583 |
| 第一版 | 缺失 | 15,287 | 2,583 |
| 第二版 | 有，25 行 | 16,173 | 2,140 |

读取对应 `inspection.rs`，保留原编号 16。输入多 886 字节，整体预算保持在原上限。
第二版的两个真实固定样本共 11 份请求与账本长度精确吻合。3 份确实恢复了这一片段，
两份样本仍未尝试写入。完整任务的 35 份匹配请求里，1 份恢复了 `inspection.rs` 的
版本 76。这次恢复发生在首次有效写入之后。
[定点对照](evidence/same-request-replay.json) · [真实请求统计](evidence/restorations.json)

## 官方对照

固定断点使用 JG-0056 的冻结补丁和同一收尾输入，初始仅缺工程验收。
每例单 Run、65,000 tokens。完整任务使用同一干净树、每 Run 225,000 tokens、
最多三个 Run。所有状态按独立评分与终局快照统计。

| Flash V7 | 固定断点正式交付 / 已知 tokens | 完整任务正式交付 / 已知 tokens |
| --- | --- | --- |
| 主线新对照 | 1/2 · 60,529、58,737 | 0/1 · 662,266 |
| 第一版回填 | 0/1 · 61,647 | 0/1 · 661,330 |
| 第二版回填 | 0/2 · 58,528、59,709 | 0/1 · 663,541 |

本次完整主线仅有 1 次有效写入，第一版 0 次，第二版 8 次并通过行为。
第二版尚缺完整交付，且首次写入早于恢复片段。两个回填版均保留为隔离候选。
[完整任务回执](evidence/long-trials.json) · [工程断点回执](evidence/fixed-trials.json)

## 当前源码与旧发现历史

第二版中再比较起始上下文。两个新鲜版本化读取位于写入后，包含诊断处的
`inspection.rs` 和调用处的 `commands.rs`。仅增加这两次读取时，首请求从
44,023 增至 47,796 字节，样本仍没有有效写入。再省略夹具的六项编辑前发现读取时，
两个首请求为 30,546、30,576 字节，四例的初始文件指纹完全相同。
两个精简样本都写入了实际代码，均通过独立行为、兼容性、保留用例和工程检查。
模型分别使用 60,712、59,017 tokens，单 Run 结束时三项正式检查均因写入失效。
[首请求对照](evidence/first-request-pressure.json)

## 真实验收续跑

第一份精简样本先直接续跑同一 Task，沿用原输入。该 Run 额外耗用 58,724 tokens，
改动了已经独立通过的补丁，三项验收仍然缺少当前快照回执。独立评分再次通过。

随后，两份当前已能独立通过的补丁分别执行已有的三个登记检查。测试驱动通过 Fake 的
确定性动作调用真实验证工具，保留同一 Task 和相同的验证命令。三项验收的前后快照均绑定当前
快照后，才用 Flash 和 35,000 tokens 的额外上限完成最后报告。

| 样本 | 正式续跑增加 | 全部官方 tokens | 终局 |
| --- | ---: | ---: | --- |
| 精简 1，包含一次普通续跑 | 1 次请求，16,479 tokens | 135,915 | Completed，独立通过 |
| 精简 2，直接自动验收后续跑 | 2 次请求，15,953 tokens | 74,970 | Completed，独立通过 |

两份补丁从自动验收开始到最终判分的摘要均保持一致。第二份的修复将状态参数归入
`StatusOptions`，兼容性及回归仍由外置评分器核对。两次正式续跑都复用原 Task。
[真实验收和续跑回执](evidence/resume-results.json) · [已验收补丁](evidence/verified-lean-patch.diff) ·
[可复现驱动](evidence/resume_verified_patch.py)

本轮按照外置评分挑选了两个已正确的固定补丁，用来隔离收尾过程。下一项从干净树跑完整任务，
以真实写入和当前验收失效为启动条件，为执行已登记检查与模型收尾留出同一总预算内的空间。
完整任务以同一独立通过、有效快照、修改范围和零人工改码为验收。完整对照见
[JG-0058](../JG-0058-verified-closeout-reserve/README.md)。

## 复现与验证

固定断点使用 JG-0043 的 `checkpoint.py`，指定 JG-0056 的
[补丁](../JG-0056-verified-delivery-phases/evidence/quality-checkpoint.diff)和
[阶段输入](../JG-0056-verified-delivery-phases/evidence/quality-input.txt)，传入
`--argument-diagnostics --max-tokens 65000`。新鲜源码组增加
`--current-source crates/jiguang-cli/src/inspection.rs:1:57` 和
`--current-source crates/jiguang-cli/src/commands.rs:193:216`。精简组再加
`--skip-discovery-reads`。完整任务使用 JG-0040 的正式运行器。

请求重放在对应候选上应用[重放补丁](evidence/trace-diagnostic-source.diff)，构建
`jiguang-platform` 的 `trace_request_visibility` 示例。定点重建指定序号 108，
候选比较使用 `JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH=1`。
[真实请求计数脚本](evidence/measure_restored_source.py)只保存实际编码长度一致的记录。

第二版通过格式、严格 Clippy、101 项 workspace 测试、20 项离线任务和 7 个
Messages 思考恢复夹具。复现同一份已完成的 GPT 固定断点，4 份可重建请求保持原编码长度，
其中 3 份仍投影重复失败提示。[回归记录](evidence/regressions.json)
