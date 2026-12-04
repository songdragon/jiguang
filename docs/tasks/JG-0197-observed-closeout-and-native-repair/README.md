# JG-0197 可验证的增量终审与原生修复调用

[任务索引](../README.md)

## 背景与原因

GPT 分页已通过独立验收和两种故障注入。授权格式化后测试文件字节保持相同，旧账本按
可能改动工作区处理，最终审查仍需要完整 diff。Flash 搜索的最后一条低预算请求已带齐
相关源码，模型却在回复中请求调用方提供编辑工具的 JSON，实际没有发出编辑调用。
[对照结果](../JG-0196-repair-and-closeout/README.md#验证与结果)

## 目标与验收

- [x] 从原编辑和用量重放格式化、验收与终审，核对新证据能区分无改动和未知结果。
- [x] 使用真实 GPT 验证同一已验收补丁能否在原 1,453 token 余额内完成终审。
- [x] 核对 Flash 的请求在原额度内明确要求原生工具调用，使用同一失败快照实际执行该编辑。

## 过程与取舍

运行时只跟踪对当前终审修复文件执行的、已授权的单文件 rustfmt。成功执行且前后工作区
快照一致时，在该动作的完成事件中追加可选证明。旧事件可以继续读取。增量终审要求此前已有
内部复核发现、它之后只发生授权的无改动格式化、所有登记验收在当前同一快照上有效。
短请求展示此前发现和精确变动，省略两端相同的上下文行。格式化改变了快照或证据缺失时，
沿用完整审查路径。

Flash 的短预算回归修复使用明确的调用责任与工具类型。官方 DeepSeek Messages 在非思考模式
支持 `tool_choice: any`。原生工具集合仍由吉光的路径、版本和源码范围校验约束，模型也可以
通过 `request_input` 报告确切的外部阻塞。[DeepSeek Messages 兼容性](https://api-docs.deepseek.com/guides/anthropic_api/)

## 验证与结果

### GPT-6.2 Sol 分页

用原模型实际给出的编辑和用量回执重放修复。运行时观察到授权 rustfmt 完成前后的完整
工作区快照一致，重新执行全部登记验收后仍为同一快照。缩短的审查请求共 1,200 字节，
预留 **1,328 输入和 124 输出 token**，在原余额 1,453 token 内发出，无工具。
旧请求预估输入 7,976 token。

模型实报输入 247、输出 81，共 **328 token**，终态为 `Completed`。它确认新增回归核对
Run ID 全局不存在、命令成功且 stdout 为空。最终补丁 SHA-256 等于 JG-0196 中独立评分
6/6、检出两种分页故障的补丁，最终工作区快照等于已验收快照。此次验证由此前真实编辑的
运行时重放和一次真实终审组成，从保留状态进入，适用于验证续作和终审机制。
[终审离线重放](evidence/replay.py) · [重放回执](evidence/gpt-replay.json) ·
[真实终审程序](evidence/live_closeout.py) · [真实回执](evidence/gpt-closeout/result.json) ·
[评分与终态等价证据](evidence/gpt-closeout/score-equivalence.json)

### DeepSeek Flash 搜索

使用同一失败快照和 5,312 token 余额，官方端点接受了包含 `tool_choice: any` 的非思考请求。
Flash 发出一次原生 `edit_file`，运行时校验路径和版本后写入。模型补了工具结果行的解析，
原先失败的短行和普通长行两项回归均通过。超长字面量用例仍把匹配必须出现在预览开头当成
要求。实际协议允许保留匹配前的源文本。此外，同一测试文件原有 Clippy 错误尚未修复，工具
描述仍缺失。实耗输入 3,351、输出 604，共 **3,955 token**，余 1,357，终态
`BudgetExhausted`，独立改动范围门槛未通过。
[发送条件与合法编辑](evidence/flash-native/wire-evidence.json) ·
[真实结果](evidence/flash-native/results.json) · [补丁](evidence/flash-native/candidate.diff)

本轮调用验证了 GPT 的终审通路及 Flash 从阻塞请求到实际编辑的进展。完整同题与三模型冷启动
仍待复验。288 项 Rust 测试、格式检查和严格 Clippy 通过，20 项 Fake 任务及 4 项中断恢复通过。
[Fake 评估](evidence/fake.json)
