# JG-0084 保留回归里实际失败的子进程诊断

[任务索引](../README.md) · [上一轮证据](../JG-0083-backtrace-call-sites/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

上一轮 GPT 看到 `status` 报工作区没有任务，将 `run` 改成了不存在的 `loop`。本地复查表明原 `run` 在读取布尔值形式的 `--verify false` 时退出，CLI 要求的是 JSON argv 数组。这是启动命令的失败，晚一步的状态查询无法说明根因。

- [x] 在同一失败补丁和 9,536 token 帽内，离线抓包对照实际启动命令、退出码和原始 stderr 的可见性。
- [x] 用官方 GPT 对同一检查点续跑。保留原评分、实际写入和下一层检验结果。
- [x] 用同一 Flash 起始补丁和 5,964 token 上限，隔离验证保留思考模式能否减少伪占位编辑。
- [ ] 在同预算的单 Run 完成后续 Fake 解析修复和全部独立验收。继续验证两道原题和完整开发流程。

## 证据呈现与离线对照

登记检查可以在日志的一行中携带 `jiguang-check-invocation` JSON 记录。核心只接受一个有效、最多 640 字节的失败调用报告，保留 argv、非零退出码及 stderr。它是定向修复的非可信数据，执行和授权继续走既有工具。模型的工具范围维持原路径和版本摘要。评估中的包装器在原回归失败后运行已知的离线参数探针，保留原回归退出码和独立评分入口。它使用 Fake 配置生成诊断，避免触发模型调用。 [回归包装器](evidence/verify_fixture.py)

[复现脚本](evidence/replay_failure.py) 使用两份固定二进制、同一冻结补丁、同一登记回归和 9,536 token 上限。两份实际回环请求都拥有状态失败、调用点和 `edit_file`。原构建发送 7,968 字节，未带参数解析 stderr。候选发送 8,388 字节，将 `Expected a JSON argv array` 一并呈现，剩余输出 1,020 token。 [机器回执](evidence/wire-comparison.json)

## 官方模型结果

| 试验 | 实际 token / 上限 | 结果 |
| --- | ---: | --- |
| GPT‑6.2 Sol，修复请求附启动 stderr | 2,085 / 9,536 | 保留 `run`，将 `false` 改为 `r#"["false"]"#`，越过参数解析。公开及保留行为、全目标编译通过；格式、严格质量和新增回归失败。 |
| DeepSeek Flash，定向请求保留思考 | 3,895 / 5,964 | 首个请求 8,538 字节，预留 1,567 输出 token，填满输出并被供应商截断。没有派发写入，初始补丁仍未通过完整评分。 |

GPT 的官方请求为 8,363 字节，实际 1,951 输入和 134 输出。写入后的回归首次报告 `Fake script: data did not match any variant of untagged enum ScriptEntry`。它之前尚未执行到这一步。现有用量估算随后要求 8,218 输入和至少 768 输出，剩余 7,451，下一次请求未发出。最新代码在定向等值断言中保留最多两行嵌入式 stderr，同时保留断言两侧的值。已有回归测试覆盖 `Task:` 后跟 Fake 解析错误的日志形态。 [GPT 实际补丁](evidence/openai-resume.diff)

Flash 仅在隔离构建中去掉定向修复的禁用思考分支。主线保持原有规则。两个官方调用实际合计 **5,980 token**，合计上限 **15,500**。GLM 沿用上一轮独立验收回执。后续 Flash 实验应把编辑参数正确性和思考额度分开测量。 [官方回执](evidence/official-results.json) · [Flash 隔离增量](evidence/flash-keep-thinking.diff)

## 独立评分的参考样本

离线人工参考在隔离工作树修正 `--verify` 的 JSON argv、Fake 脚本的 `ToolCall` 字段并运行 Rustfmt。公开和保留行为、全目标编译、格式、严格质量以及新增回归全部通过。该样本确认这份 GPT 起始补丁可以在原评分下完成，保留模型补丁的原独立分数。下一轮应给模型保留真实 `ScriptEntry` 契约与可编辑位置，并在 7,451 token 的实际剩余额度内先证明请求可发送。 [人工参考补丁与评分](evidence/fixture-reference-grade.json)

最后构建通过 Rustfmt、严格 Clippy、137 个 Rust 测试、20 个 Fake 任务和四个中断恢复场景，误完成 0。八个本地签名回放与恢复夹具通过。

Fake 夹具的剩余额度和定向修复见 [JG-0085](../JG-0085-followup-repair-budget/README.md)。
