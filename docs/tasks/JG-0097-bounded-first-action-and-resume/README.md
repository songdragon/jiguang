# JG-0097 让首次编辑接住单项动作并支持从编译诊断续作

[任务索引](../README.md) · [上一次运行的终局证据](../JG-0096-formatter-scope-and-compiler-repair/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

上一轮 Flash 在首写阶段连续五次返回多调用的探索批次。GPT 已拿到工作区的 E0425 诊断和精确读文件回执，独立保留这些资料后可以验证实际续作，免去再从空白起点付一次完整探索成本。

- [x] Flash 首写阶段每轮只执行一个可用动作。一次窄读取之后优先保留刚读范围并进入编辑，写入后恢复普通工具视图。
- [x] GPT 从同一任务修订、同一工作区快照恢复。使用已有的登记诊断和源码版本，修复后复验原检查，并用原评分判断完整交付。
- [x] Flash 从干净树跑事件分页原题，GPT 在保留备份和原账本的前提下续跑长行搜索。分别验证并记录两条路径的额度。

## 实现

`openai-responses-v5` 在显式续作时接受当前任务修订里与新 Run 起点精确匹配的编译失败。先前确认的文件改动与版本化读取可以直接用于该编辑。文件快照、验收命令、任务修订和不确定恢复沿用原检查。编译修复写入后重跑失效检查。待补回归的请求可以保留确认未受其他文件修改影响的同目录测试例子，并去掉等价的已登记命令列表。

`deepseek-flash-messages-v13` 在已有已读源码且连续探索的首写阶段，给出版本化编辑、新增登记文件或一次窄读取。模型实际提交批次时，提交版依照原顺序选取第一个符合当前阶段的动作。如果只取原批次的一部分，只将已执行动作的结果作为一般工具观察送回模型，避免续接不完整的原生配对。读取范围上限 96 行。完成读取后，源码投影优先保留目标文件；完成首次写入后恢复普通工具视图。原工具预算、权限和写入验证继续生效。

## 官方结果

两项使用同一个封存构建，合计新增 **57,802 token**。桌面基准继续复用，独立评分按原来的用例和命令执行。

| 路径 | 实际用量 | 独立结果 |
| --- | ---: | --- |
| GPT‑6.2 Sol · 长行搜索续作 | 9,923 token，3 请求，累计 64,575 token | 复用上次源码并修复 E0425。公开行为、编译通过。新增回归漏传 `--verify`，格式、严格 Clippy、回归和独立行为检查失败。 |
| DeepSeek Flash · 事件分页干净树 | 47,879 token，8 请求 | 封存版本将首写批次整体拒绝。三次拒绝均为多项读取，未产生写入，独立验收失败。 |

GPT 续作追加上限是 16,000 token。续作用已有部分生产改动和原工作区快照，累计用量包含了此前的 54,652 token。 [GPT 封存配置](evidence/openai-resume/manifest.json) · [GPT 账本摘要](evidence/openai-resume/receipt.json) · [GPT 独立评分](evidence/openai-resume/grade.json) · [最终补丁](evidence/openai-resume/candidate.diff)

续作脚本先备份原有隔离工作树并复制账本，继续在原隔离路径运行登记命令。原成绩和补丁文件保留；最终补丁在另一个检出中独立评分。最初的评分脚本调用误用了单 Run 的账本汇总入口，实际 Run 已终止。修正后按续作 Run ID 读取原账本，完成了独立评分，无需追加调用。 [续作及复核脚本](evidence/continue_gpt.py)

Flash 沿用 64,000 token 上限。8 个请求可按原字节数重建。提交前进一步复核三份未执行回复的工具形状，将行数上限从 80 调到 96，并从批次选择首个适用动作。三份历史回复均可选出一个合规读取。这项结果来自离线对照，实际采取第一次选中动作后的模型行为待复验。 [Flash 官方回执](evidence/deepseek-events/receipt.json) · [精确请求回放](evidence/deepseek-events/prewrite-wire.json) · [拒绝批次复核](evidence/flash-rejected-reads.json) · [V12 历史批次](evidence/flash-prior-batches.json)

在隔离检出应用 [JG-0092 回放夹具](../JG-0092-receipt-calibration/evidence/trace-calibration.diff) 和 [本轮回放片段](evidence/replay-first-action.diff)，再用该夹具构建并重建首写前请求。片段里的 80 行提示是复现已封存官方请求所用的历史文本。

## 本地验收

Responses 夹具验证稳定扫描结果可以跨 Run 复用，并在真实 `rustc` 复验通过后完成。Messages 夹具覆盖一次返回长读和合规窄读的批次，只执行合规项。下一轮只开放编辑，随后普通工具与最终验证恢复。

格式、严格 Clippy、162 项 Rust 测试通过。固定离线任务 20/20、写后恢复 4/4、签名前缀夹具 8/8。
