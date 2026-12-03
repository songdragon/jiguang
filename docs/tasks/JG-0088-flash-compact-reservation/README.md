# JG-0088 减少 Flash 定向修复请求并校准预算预留

[任务索引](../README.md) · [上轮固定复放](../JG-0087-unchanged-edits/README.md) · [桌面固定基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

Flash 在 5,964 token 的 Run 内已使用 2,729，剩余 3,235。旧的纠正请求约 9.5 KB，吉光按字节估算约 4,900 输入 token，并保留最低 768 输出。停止发生在客户端预检。模型窗口由供应商单独约束。 [DeepSeek 模型规格](https://api-docs.deepseek.com/quick_start/pricing/)

- [x] 在实际读到了登记回归所指的原文行时，紧凑请求去掉可从登记入口精确恢复的重复命令和可选的旁支参考。保留任务目标、约束、项目指令、补充输入、检查状态、诊断证据以及当前文件版本。
- [x] 用冻结的原始使用量、本地 tokenizer 和实际请求验证紧凑预留能让纠正请求进入原预算。
- [x] 跑一次 Flash 官方请求回放并独立验收，记录每轮估算、实际用量和最终工作区结果。

## 过程与取舍

原请求中的登记检查脚注约占 1 KB，两段参考约占 800 字节。只有脚注的每项 ID 和完整命令与结构化登记逐字匹配时才省略。未登记的命令、不同参数以及用户随附说明都会保留。保留已通过和未通过的检查 ID，执行器仍用登记命令与最终快照重验。

标准估算无法容纳最低输出时，Flash 官方 Messages 适配器才为该紧凑请求使用 `ceil(5 × bytes / 16) + 128`。使用同一冻结任务附近的回执校验，四份记录的输入用量分别为每字节 0.266、0.269、0.269、0.277 token。局部校准是预留估算，实际消耗以官方 usage 为准。一般请求、第三方端点、其他模型仍走各自原有估算。输出至少预留 768，原总上限继续生效。

本地 tokenizer 只用于证据核对。使用 `tokenizers==0.22.2` 读取官方固定版本的 tokenizer JSON，对回环请求的 UTF-8 JSON 直接计数。服务端模板、工具格式和缓存账本可能造成差异，模型回执用于最终对账。 [Flash tokenizer](https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash/blob/517ef62/tokenizer.json) · [Messages usage](https://api-docs.deepseek.com/guides/anthropic_api/#streaming-and-token-usage)

## 离线验证

| 纠正请求 | 旧构建 `5977195` | 候选构建 |
| --- | ---: | ---: |
| Messages JSON 字节 | 9,460 | 7,379 |
| 对原始 JSON 调用本地 tokenizer | 2,575 | 1,970 |
| 官方适配器旧标准预留 | 4,858 | 3,818 |
| 将紧凑估算公式代入两个请求 | 3,085 | 2,434 |
| 计入最低 768 输出后总预留 | 3,853 | 3,202 |

候选保留了项目指令全部 2,407 字节、`&run.stdout` 原文和已观测的持久化序列。回环捕获候选纠正请求时回放了原模型用量 2,729，旧构建只为捕获等价请求使用三 token 合成用量。回环总预算与官方不同，分别报告。 [复现脚本](evidence/audit_request.py) · [请求对照](evidence/flash-wire-comparison.json)

格式、严格 Clippy、143 项 Rust 测试和文档测试通过。20 项离线评测通过，误报完成 0，写后恢复 4/4，Messages 签名前缀夹具 8/8。

## Flash 官方验收

使用与回环候选 SHA-256 相同的 CLI 二进制和原 **5,964 token** 上限，仅跑一次官方 Run。首轮模型答复被定向修复校验拦下，账本保留了实际用量与错误。第二轮在原预算限制内启用紧凑预留，成功写入回归测试，随后执行登记验证和已授权的单文件 Rustfmt。

| 请求 | 字节 | 输入和输出预留 | 实际输入和输出 | 结果 |
| --- | ---: | ---: | ---: | --- |
| 首轮 | 7,253 | 3,755 + 2,209 | 1,990 + 97 | 定向修复拒绝输出。 |
| 第二轮 | 7,409 | 2,444 + 1,433 | 2,021 + 243 | 成功编辑。 |

实际用量共 **4,351 token**，余 **1,613**，未超额。最终快照通过公开行为、独立保留行为、编译、格式和严格质量。新增回归先在格式化前通过，格式化后重验失败。之后展开到一般请求时，当前估算需要 7,227 输入和至少 16 输出，Run 正确结算为 `budget_exhausted`。 [官方账本与独立验收](evidence/flash-official-result.json) · [实际候选补丁](evidence/flash-candidate.diff)

## 同题回归稳定性

Flash 修正了原来只读 stdout 的问题，但保留了 `run_ids.sort()`。回归随后按排序后的 UUID 拼接分页，并与时间顺序的账本比较。对同一 Flash 补丁使用新的临时 SQLite 测试数据复跑 10 次，4 次通过，6 次在同一个顺序断言失败。GPT 补丁使用首次出现顺序去重，两个桌面补丁从按序返回的 `run_started` 事件取 ID。三份补丁在同一离线步骤各通过 10/10。 [重复回归工具](evidence/repeat_regression.py) · [各补丁的 10 次结果](evidence/repeated-regression.json)

复跑使用原始补丁，未调用桌面应用或模型。后续验证需让 Flash 覆盖这项持久化顺序，并避免把一次通过的随机回归算作完成。两道原题的端到端对比仍在 [JG-0073](../JG-0073-blind-self-development/README.md) 下跟踪。

从该补丁读取顺序故障并继续验证，见 [JG-0089](../JG-0089-stable-regression-repair/README.md)。
