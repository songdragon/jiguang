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
- [x] GPT 在原余额内取得真实终审和独立验收。
- [x] GPT 的分页回归同时拦截只返回首个 Run 和未知 Run 泄漏两项反例。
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

### 编号格式与夹具定向实测

同一构建 `a4593aa`，沿用各自检查点的补丁、原验收和剩余任务额度。
GPT 首先读取 SQLite 格式差异，随后 Responses 流返回失败，没有用量回执。
运行时保守结算该请求预留的 10,786 token，其中输入估算 9,439、输出上限 1,347。
终态为 `Failed`，工作树未写入，独立验收仍为 5/6。现有响应无法确定供应商失败原因。
[GPT 原始回执](evidence/jg209-gpt-numbered/results.json)
· [事件账本](evidence/jg209-gpt-numbered/openai-events/events.jsonl)

Flash 从事件 93 开始，只允许一次模型请求。实际用量为 1,940 输入和 117 输出。
模型让两份输入内容一致，同时改动了夹具辅助函数。后者引用了作用域外的
`expected`，登记检查报 E0425，独立验收为 2/6。终态为单次请求上限引起的
`BudgetExhausted`，原任务仍有 8,464 token。
[Flash 原始回执](evidence/jg209-flash-comparison/results.json)
· [事件账本](evidence/jg209-flash-comparison/deepseek-events/events.jsonl)
· [两次实测归档的校验和](evidence/closeout-archive-sha256.json)

### 缩小请求与编辑权限

GPT 的定向请求只提供编号源码、项目指令和用户约束，工具参数固定源版本、行区间
和替换文本。OpenAI Responses 显式选择此工具，关闭并行调用。离线回放的请求为
3,953 字节，预留 4,081 输入与 1,024 输出，实测旧请求为 9,311 字节。
流错误保留事件类别、安全错误码和符合格式的请求 ID，供下一次复验定位。
[精简请求](evidence/gpt-compact-format-wire.json)
· [Responses 工具选择参数](https://developers.openai.com/api/reference/resources/responses/methods/create)

Flash 从同一事件离线回放，只公开第 153–157 行的夹具输入和验收参数。同一范围
也在执行前校验，跨出该范围的辅助函数编辑会被拒绝。新请求为 5,750 字节，原
定向实测请求为 7,189 字节，输出上限保持 1,024 token。
[精简请求及工具范围](evidence/flash-caller-only-wire.json)

人工在隔离工作树只改输入内容时，独立验收为 4/6，剩余失败为格式和
`clippy::manual_clamp`。进一步改为 `clamp(1, 3)` 并对测试文件运行 Rustfmt 后，
同套验收为 6/6。这两个补丁仅用于定位还需完成的工作，模型修复与真实终审仍待复验。
[仅修输入的评分](evidence/flash-content-only-judge.json)
· [隔离诊断补丁](evidence/flash-synthetic-full.diff)
· [完整评分](evidence/flash-synthetic-full-judge.json)

吉光当前构建通过格式检查、严格 Clippy 和 304 项锁定依赖的 Rust 测试。
Fake 20/20，写后中断恢复 4/4，误报完成 0。精简请求和人工隔离诊断均为离线验证。
[本轮 Fake 结果](evidence/closeout-fake.json)

### 实测定位 GPT 协议错误和 Flash 空编辑

构建 `2809003` 中，GPT 的 3,953 字节请求仍在 Responses 流内失败，独立验收
5/6。未收到供应商用量，吉光本地预留为 5,105 token。用纯合成的工具请求复现后，
原始事件在顶层 `error` 对象给出 `invalid_function_parameters`。服务端拒绝严格
schema 中带引号或换行的字符串字面量。新版的多行文本经消息传递，由运行时核对
精确内容，工具 schema 继续固定文件版本和行号。SSE 解码也会记录这种嵌套错误码。
新版离线请求为 4,050 字节。
[真实回执](evidence/jg210-gpt-compact/results.json)
· [合成协议复现](evidence/gpt-strict-schema-reproduction.json)
· [新版线协议](evidence/gpt-rustfmt-literal-in-message-wire.json)

同构建 Flash 实耗 1,577 输入与 122 输出 token。返回的范围编辑不改变文件，
运行时在落盘前拒绝，独立验收为 3/6。新版保留第 153–157 行的编辑范围，
另附辅助函数如何写入两个 `cmp` 输入的只读代码，要求给出有实际变化的替换。
新版离线请求从 5,752 增为 6,330 字节。
[真实回执](evidence/jg210-flash-caller/results.json)
· [新版线协议](evidence/flash-read-only-operands-wire.json)
· [实测归档校验和](evidence/strict-schema-archive-sha256.json)

### 同一修复构建的真实结果

两模型均使用 `9cfbeae`。沿用各自原题、原工作树检查点、登记权限和独立评分。
GPT 的历史冷启动用量加本次续作共 21,613 token，Flash 的额度扣除了同检查点
上一轮无变化编辑的 1,699 token。

| 模型 | 本次实报 | 独立验收 | 终态 |
| --- | ---: | ---: | --- |
| GPT-6.2 Sol，格式修复加终审 | 6,399 | 6/6 | `Completed`，五项登记验收同快照通过 |
| DeepSeek Flash，夹具修复 | 1,829 | 4/6 | `BudgetExhausted`，达到一次请求上限，剩 6,993 token |

GPT 的格式请求为 4,050 字节，实耗 1,127 token。终审实耗 5,272 token。自动化
故障注入发现，它的新增回归能拦截“只返回首个 Run”，但漏检“未知 Run 返回
其他事件”。独立行为探针在同一注入补丁上识别出两处故障，因此应把漏检作为
下一次终审的明确发现。
[GPT 终态及验证](evidence/jg210-gpt-literal/results.json)
· [首 Run 反例](evidence/jg210-gpt-literal/first-run.json)
· [未知 Run 反例](evidence/jg210-gpt-literal/unknown-run.json)

Flash 在 6,332 字节的请求中仅编辑了夹具调用处。编译、回归、公开行为和独立
行为通过，新增回归拦截两个已知反例。还需修复 `clippy::manual_clamp` 与格式。
在同一快照离线回放，质量请求带有实际 Clippy 建议与版本化源码。原余额内可
预留 4,774 输入及 2,219 输出 token。
[Flash 真实回执](evidence/jg210-flash-operands/results.json)
· [首 Run 反例](evidence/jg210-flash-operands/first-run.json)
· [未知 Run 反例](evidence/jg210-flash-operands/unknown-run.json)
· [质量请求回放](evidence/flash-quality-replay.json)

### Flash 在原余额内通过全部独立验收

沿用 `9cfbeae` 和上次写入后的工作树，继续使用原余额 6,993 token 与八次工具。
模型实耗 2,630 输入与 126 输出，按诊断修复了 `manual_clamp`。运行时执行原已授权
的单文件 Rustfmt，然后在同一快照通过五项登记验收。原独立评分为 6/6，
新增测试在最终补丁上仍拦截两项故障注入。
整条预算链累计 21,763 token，剩 4,237。只读终审的输入预留为 11,162、最低输出
128，未发出这条请求，终态仍为 `BudgetExhausted`。
[真实结果](evidence/jg210-flash-quality/results.json)
· [状态与验收回执](evidence/jg210-flash-quality/deepseek-events/events.jsonl)
· [首 Run 反例](evidence/jg210-flash-quality/first-run.json)
· [未知 Run 反例](evidence/jg210-flash-quality/unknown-run.json)

两款模型的续作补丁均达到冻结桌面基准的分页 6/6。GPT 的未知 Run 反例、Flash 的
真实终审，以及同一候选从干净树完成两题的结果，继续作为超越基准的验收缺口。
桌面输入、输出和成绩从原归档复用。
[桌面固定基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

格式、严格 Clippy、304 项 Rust 测试、20/20 Fake、4/4 写后恢复通过，误报完成为 0。
[离线结果](evidence/strict-schema-fake.json)
· [本轮实测及故障注入校验和](evidence/literal-and-operands-archive-sha256.json)

### GPT 处理独立反例反馈

从 GPT 已完成的检查点续作，沿用原任务剩余的 4,387 token 和六次工具。
将独立验收发现的未知 Run 漏检通过 `resume --repair-regression regression`
送回吉光。模型消耗 2,708 token，只编辑登记的分页回归。最终补丁通过同一套
6/6 独立验收，新增断言把故障注入拦截从 1/2 提升到 2/2。原冷启动与两次
成功续作在这条预算链实报累计 24,321 token。

吉光内部跑过回归、行为、编译和格式，六次工具额度耗尽时还未登记质量验证，
因此新快照的终态为 `BudgetExhausted`。独立评估另在同一补丁上通过严格质量
验证。需要在修复前保留完整验证所需的工具额度。
[真实回执](evidence/jg211-gpt-mutation/results.json)
· [首 Run 反例](evidence/jg211-gpt-mutation/first-run.json)
· [未知 Run 反例](evidence/jg211-gpt-mutation/unknown-run.json)
· [校验和](evidence/gpt-mutation-archive-sha256.json)

[JG-0205](../JG-0205-flash-review-reservation/README.md) 继续跟踪 Flash 终审的输入预留。
