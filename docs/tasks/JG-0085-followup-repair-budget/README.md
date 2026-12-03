# JG-0085 在剩余预算内修复 Fake 脚本夹具

[任务索引](../README.md) · [实际失败补丁](../JG-0084-failed-command-evidence/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

上一轮 GPT 修好了 `--verify` 的 JSON 形态，真正运行到 Fake 脚本解析时失败。失败断言在第 133 行，实际错误的 `ToolCall` 在第 99 行，超出原读取范围。上一轮还有 7,451 token，但请求预检没能容纳另一次定向编辑。

- [x] 用构建后的同一 CLI 重现错误脚本，并运行一个成功读取文件的正确脚本，保留退出码、实际 serde 错误及工作示例。
- [x] 通过同文件、同摘要的补读取得实际错误位置。离线证明请求同时保留原任务、仓库指令、错误、示例及可编辑源码。
- [x] 在相同的 7,451 token 上限下单独比较预算预留策略，校核预留与实测用量。
- [x] 固定真实模型补丁，用已授权的确定性格式步骤与同一评分器验证剩余检查。
- [ ] 真实模型补齐所有独立验收并正确结束，继续覆盖两道原题和两款主要模型的完整开发流程。

## 实现

登记回归可在 `jiguang-check-invocation` JSON 中额外提供 `source_line` 和 `working_example`。报告继续限定 640 字节并作为非可信数据呈现。源码坐标仅用于补读已登记的回归文件，工作区摘要和编辑前置条件沿用现有校验。紧凑请求在确认读到错误位置后，用窄断言片段与错误源码分别呈现。工作示例由验证器在独立临时 Git 仓库用实际 Fake 读取确认。验证器保留原回归退出码，独立评分仍运行原验证脚本。 [回放脚本](../JG-0084-failed-command-evidence/evidence/replay_failure.py)

## 预算对照

同一份 GPT 补丁和原始题面，在回环 HTTP 捕获。主线预留算法下，原先要求约 8,395 输入加 768 输出 token。增加定位信息并收窄片段后，需约 8,120 输入加 768 输出 token，仍超 7,451。

隔离候选仅在 GPT‑6.2 Sol 紧凑定向修复被原 token 预留拒绝时，按 ASCII 字节数的三分之二向上取整、非 ASCII 字节逐个计入，再加 512 预留。HTTP 字节上限、签名前缀和实际使用量结算继续使用原路径。回环地址专用于同算法的离线夹具，正式调用使用原 OpenAI 官方端点。捕获请求为 8,041 字节，保留 980 输出 token。逐字核对原任务和项目指令，确认直接错误、已验证示例、代码行和 `edit_file` 同时在请求。该估算候选单独保存，主线的预留算法保持原样。 [隔离增量](evidence/calibrated-reservation.diff) · [离线请求回执](evidence/request-comparison.json)

## 真实 GPT 续跑与确定性格式对照

将 [校准增量](evidence/calibrated-reservation.diff) 应用到 `e2857f2` 的独立检出后构建。官方 GPT 的首个请求为 7,962 字节，预留 6,417 输入和 1,034 输出，供应商实际回执为 1,922 输入和 224 输出，合计 **2,146 token**，没有超过 7,451 上限。模型将 Fake 脚本改成实际 `ToolCall` 字段，另改了夹具生成闭包及调用。公开和保留行为、全目标编译、严格质量、新增回归都通过，独立评分只剩 Rustfmt。下一次普通请求估算 14,136 输入，剩余 5,305，未获本地准入。 [官方回执](evidence/official-result.json) · [原始 GPT 补丁](evidence/openai-resume.diff)

使用正常吉光 CLI 从冻结的官方补丁开始。在隔离副本显式授权 `cargo fmt --all`，由 Fake 脚本调用格式化、依次运行五项登记检查并结案。两份工作树只有 `event_pages.rs` 被格式化步骤改动。追加模型用量为 **0 token**，吉光记录 `completed`，同一独立评分的六项检查全过。此步骤由外部试验脚本发起，官方模型的原始 Run 仍记为预算耗尽。 [格式收尾脚本](evidence/format_tail.py) · [独立通过回执](evidence/format-tail-result.json)

该结果确认 GPT 能修复这个固定检查点的行为问题，且剩余工程门可以由已授权格式化闭合。后续需在同一 Run 中验证如何触发这一步，以及格式化会话的快照对账和重验。DeepSeek Flash 和 GLM 沿用前次固定回执，当前试验没有改变它们的客户端预算策略。

主线通过 Rustfmt、严格 Clippy、137 个 Rust 测试、20 个 Fake 任务、四个中断恢复和八个签名回放夹具，误完成 0。

把格式收尾接回同一 Run 的验证见 [JG-0086](../JG-0086-format-in-run/README.md)。
