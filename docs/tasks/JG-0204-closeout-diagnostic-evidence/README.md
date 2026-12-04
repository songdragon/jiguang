# JG-0204 按实际格式与夹具诊断恢复终审

[任务索引](../README.md)

## 背景与原因

[JG-0203 冷启动](../JG-0203-budgeted-complete-review/README.md#同构建冷启动复验)
中，GPT 只剩 SQLite 源文件的一处格式差异。Flash 的回归首次编译通过，Fake
验收里的 `cmp` 因输入字节不同退出 1。通用修复没有保留这一因果关系，模型把失败
归为路径解析并引入了未定义的辅助函数。

## 目标与验收

- [x] GPT 格式恢复在模型调用前读取诊断指向的当前源码，保留原权限。
- [x] 支持对已确认的 GPT 格式诊断做精确行编辑，固定版本、区间和替换内容。
- [x] Flash 定向回放区分 `cmp` 的内容差异与读取错误。只提供相关夹具片段，
  允许对已观察到的连续源码做有边界的修复。
- [ ] GPT 在原余额内取得真实终审和独立验收。
- [ ] Flash 在原预算内重验回归修复到真实终审。

## 验证与结果

GPT 用冷启动结束时的工作树和 10,786 token 离线回放。运行时完成定向读取，
首个修复请求包含实际格式差异和当前版本。Flash 恢复到首次回归失败的事件 93，
还可用 10,521 token。请求保留两份输入内容的定义与 `cmp` 的语义，开放一个原生
范围编辑工具，将输出上限设为 1,024 token。
[GPT 定向格式请求](evidence/gpt-format-request.json)
· [Flash 回归请求](evidence/flash-comparison-request.json)

### GPT 恢复账本

构建 `88532dc` 续用冷启动的 10,786 token、14 次工具、29 次请求与 213 秒余额。
实际读取了 SQLite 格式差异处的版本。模型实耗 2,350 输入与 132 输出，旧文本未
精确匹配，因此编辑在写入前被拒绝。补丁 SHA-256 与冷启动一致，独立检查仍为 5/6。
剩 8,304 token，终态 `BudgetExhausted`。
[真实回执](evidence/gpt-format-attempt/results.json)
· [事件账本](evidence/gpt-format-attempt/openai-events/events.jsonl)

重放原格式修复起点时，编号工具只开放实际第 162–164 行和当前文件版本，运行时
仍核对 Rustfmt 报告的精确替换内容。离线新请求是 9,331 字节，上一版要求复制
旧文本的请求是 9,656 字节。新版的真实模型结果待验。
[编号格式修复请求](evidence/gpt-numbered-format-request.json)

Flash 定向回放的请求从 12,784 缩至 7,175 字节。新请求只列出 `cmp` 比较的内容
差异和可编辑源码，省略无关的事件读取范例，保留原回归断言。回放采用原 10,521
token 余额和登记权限。 [原任务恢复证据](evidence/flash-comparison-request.json)

新版通过格式检查、严格 Clippy、锁定依赖的 302 项 Rust 测试。Fake 20/20，
中断恢复 4/4，误报完成 0。
[离线验证](evidence/fake.json)
