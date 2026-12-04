# JG-0207 将回归修复定位到实际断言调用处

[任务索引](../README.md) · [分页回归复验](../JG-0206-compact-paging-fixture/README.md#事件示例实测)

## 背景与原因

分页测试调用辅助断言检查页长。失败的断言位于第 94 行，直接调用者在第
249 行，外层栈记录在第 244 行。吉光围绕外层栈读取第 228–247 行，未看到
触发断言的完整调用。随后的模型改了已经正常工作的启动函数。真实缺陷位于
默认任务入口，空字符串会作为显式任务传给 CLI。

## 目标与验收

- [x] 保留已登记文件版本和权限，读取实际失败的调用及其参数。
- [x] 在同一检查点回放修复请求，保留任务、项目规则、失败证据和准确源码，
  省略无关的外部夹具与前缀代码。
- [x] 在真实 CLI 夹具里验证显式和默认任务读取同一账本。单独复核原生成
  补丁只修正默认任务参数后的独立验收与故障注入。
- [ ] 在原预算链的实际失败点复验模型修复与终审。

## 过程与取舍

相邻的同文件栈帧可能分别指向断言调用和外层测试入口。相距不超过 16 行时，
选用直接调用者，原诊断位置与较远栈帧沿用已有处理。Flash 的登记等值断言
在拥有对应调用源码后，使用定向请求提供同一版本下的断言和调用片段。
分页夹具用 `Option<&str>` 表示任务参数，验证默认选择时不追加位置参数。

## 验证与结果

从真实运行事件 98 恢复，剩余 10,984 token 和 17 次工具。控制构建
`904ed77` 的修复请求为 16,076 字节。更新后读取第 233–252 行，
包含第 249 行的调用，修复请求为 6,445 字节，预留 3,351 输入和 1,536
输出。当前回放由本地模型替身截取请求，未调用 DeepSeek。
[预算回放](evidence/repair-replay.json) · [定向请求](evidence/focused-request.json)

新夹具原样通过真实 CLI 测试，显式任务和省略任务参数取得同一组事件。
在独立副本人工修正候选的默认任务参数并运行单文件 Rustfmt 后，独立验收
6/6、故障注入 2/2。人工诊断结果单独保存。
[夹具验证](evidence/fixture-smoke.json)
· [独立评分](evidence/synthetic-diagnostic/grade.json)
· [首 Run 反例](evidence/synthetic-diagnostic/first-run.json)
· [未知 Run 反例](evidence/synthetic-diagnostic/unknown-run.json)

### 定向修复实测

构建 `7ce0818` 走同一事件 98 的预算分支。第一个修复请求为 6,446
字节，实耗 1,854 token，模型用了不正确的版本 ID，运行时在写入前拒绝。
第二次请求实耗 1,967 token，落盘的替换只增加了换行，回归仍报同一个页长
不匹配。新增总用量 3,821 token，六项独立检查通过三项。达到两次请求上限，
该预算分支剩 7,163 token。
[真实回执](evidence/focused-run/results.json)
· [事件账本](evidence/focused-run/deepseek-events/events.jsonl)
· [归档校验和](evidence/focused-run-sha256.json)

后续将已观测的版本 ID 放入登记修复工具的整数枚举，同时保留执行端校验。
分页修复提示说明省略任务参数的语义，并要求改动实际参与失败断言的行为。
离线请求为 6,664 字节，预留 3,460 输入和 1,536 输出，原样保留失败调用。
最新保护尚待真实模型复验。
[带版本约束的请求](evidence/guarded-request.json)
· [回放](evidence/guarded-replay.json)

306 项 Rust 测试、严格 Clippy 和格式检查通过。Fake 20/20、写后恢复 4/4，
误报完成为 0。 [离线验证](evidence/guarded-fake.json)

### 保留默认任务的覆盖

构建 `a959642` 复用事件 98 的原余额。版本约束消除了之前的版本错误，
前三次请求依次产生空编辑、无变化的替换，以及把默认任务调用改成显式 ID。
最后一次编辑绕开了第一个默认任务断言，另一个默认任务断言仍失败。
实报新增 5,807 token，余额 5,177，独立评分 3/6。
[真实回执](evidence/guarded-run/results.json)
· [事件账本](evidence/guarded-run/deepseek-events/events.jsonl)
· [归档校验和](evidence/guarded-run-sha256.json)

当失败调用已显式传入空 ID，且同一文件的 `read_events` 辅助函数还无条件将
该值放入 `status --events` 的参数列表时，只开放参数构造处的确切源码行。
模型应在辅助函数中省略空 ID，两个默认任务断言及显式任务调用继续原样执行。
没有观察到这组条件时，仍使用已有的断言修复流程。回放只开放第 72 行的
`edit_lines`，保留调用点作为只读上下文。请求为 6,074 字节。
[带编辑范围的请求](evidence/argv-request.json)
· [预算回放](evidence/argv-replay.json)

构建 `4e24070` 在同一检查点复验。三次请求分别为 6,074、6,074 和 6,205
字节。两次替换的新旧文本相同，工具拒绝写入。另一次回复的读取参数无效。
候选补丁与起始补丁的逐文件变更一致。独立验收 3/6，默认任务页长断言仍失败。
本次实耗 5,189 token。退出时剩 5,795 token，触发的是本次分支的三次模型
请求上限。有效编辑仍是进入最终审查的前提。
[真实回执](evidence/argv-run/results.json)
· [事件账本](evidence/argv-run/deepseek-events/events.jsonl)
· [归档校验和](evidence/argv-run-sha256.json)

[JG-0208](../JG-0208-retain-scoped-repair-feedback/README.md#真实-flash-续作) 从该轮停止点
带着拒绝反馈续作，实际修复了参数组装。格式化后的候选独立验收 6/6，故障注入 2/2。
原预算分支在格式化后的重复验收阶段用尽时间，真实终审仍待验证。
