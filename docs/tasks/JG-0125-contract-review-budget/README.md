# JG-0125 聚焦未交付要求并回放复核预算

[任务索引](../README.md) · [真实预算回执](../JG-0123-regression-fixture-evidence/evidence/deepseek/requests.json) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与目标

长行搜索的两份候选缺少工具说明改动。Flash 在合同复核中尝试编辑已修复的实现文件，编辑因找不到唯一原文失败。最后一次请求的输入预留 6,638 token，供应商实报 3,387。后续请求在吉光本地累计额度门禁停止。零测试回归先通过了这一轮的预审，已经在 JG-0124 修复。

合同复核应先把当前 diff 与题面逐项对应，检查明确要求提交且仍缺少相应改动的交付物。预算收紧时，保留原始要求、当前文件证据和最后一次相关失败。按阶段区分模型窗口、请求体和累计额度，记录输入实报、输出实报、估算、预留和停机条件。

## 验收

- [x] 用冻结的任务、已归档补丁及模型回执重演最后一次修复和复核。确认缩短请求时仍可看到缺失项、可执行的工具与准确的文件版本。
- [x] 用同一构建复验 GPT-6.2 Sol 与 DeepSeek Flash。先用离线回放验证新分支，真实续作单独记录上限、阶段用量与独立评分。登记回归需要真实执行，完整评分还需要工具说明、行为、编译、格式与严格质量。
- [ ] 用同一构建从固定初始树完成两题冷启动，沿用已归档的 Antigravity 与 ZCode 输入、输出、补丁与评分。完成的题目数量单独比较。Antigravity 已获得 2/2，同题也达到 2/2 表示通过数相同。

## 实现与离线回放

只有 Git 状态清晰、任务已涉及至少一个改动文件，且恰好有一个具体具名路径尚未修改时，循环才提前读取该文件的前 80 行。“允许修改”本身不构成必改项。预算告急时，使用原任务、项目指令、版本化精确源码和小段 diff 复核，该路径名称和交付要求仍可见。

在冻结的 Flash 账本上，本地复核请求从 14,474 字节缩至 8,245 字节，首次送模已看到 `tool_specs.rs` 的原始说明和当前版本。按 Flash 官方适配器现用公式，输入预留 4,251 token，原运行剩余 5,384 token 可预留 1,133 输出，高于该阶段最低 1,024。此项是对原剩余预算的离线估算，真实用量另取供应商回执。[回放](evidence/replay.json) · [脚本](evidence/replay.py)

## 官方续作

同一候选构建，两例各追加 15,000 累计 token 上限。GPT 从 JG-0123 失败检查点续作。Flash 回到 JG-0122 确认仍待修复的回归占位版本，先验证工作区补丁与原归档字节一致。这两个续作的起点不同，分别记录用量。

| 模型 | 本轮实报 token | 实际进展 | 独立评分 |
| --- | ---: | --- | --- |
| GPT-6.2 Sol | 6,792 | 真实回归执行通过，五项登记检查通过。复核请求读到原工具说明后继续读取三个其他文件，剩 8,208 token 时退出。 | 未通过，缺工具说明 |
| DeepSeek Flash | 8,912 | 生成两个能运行的回归，均因缺 `--verify` 失败。下一次补丁的旧文本不匹配。尚未进入合同复核。 | 未通过，缺工具说明，回归仍失败 |

GPT 该题累计 62,197 token。Flash 此续作链累计 48,512 token，计入此前从同一检查点运行的另一条分支后全题累计 65,128 token。本轮两家合计实报 15,704 token。两份最终评分均卡在改动范围门槛。[GPT 评分与账本](evidence/openai/receipt.json) · [GPT 调用与验收](evidence/openai/ledger-summary.json) · [Flash 评分与账本](evidence/deepseek/receipt.json) · [Flash 调用与验收](evidence/deepseek/ledger-summary.json) · [Flash 原始回归诊断](evidence/deepseek/regression-diagnostic.txt)

格式、严格 Clippy、214 项 Rust 测试、离线任务 20/20、写后恢复 4/4 和签名 Messages 回放通过。[离线任务](evidence/offline.json) · [签名恢复](evidence/recovery.json)

后续增加工具范围验证，GPT 长行搜索续作通过了独立评分。见 [JG-0126](../JG-0126-scoped-closeout-repairs/README.md)。
