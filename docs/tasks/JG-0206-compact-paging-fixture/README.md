# JG-0206 简化分页回归的启动夹具

[任务索引](../README.md) · [Flash 终审预算](../JG-0205-flash-review-reservation/README.md)

## 背景与原因

原分页冷启动在三次请求后通过编译、行为和质量检查。第四次请求实耗 5,296
token 生成登记回归。模型借用了另一个集成测试的 `cmp` 夹具，但把输入文件和
预期文件分别写成不同内容，导致新回归在分页断言前失败。后续还需要单独修复
夹具、Clippy 和格式，挤掉了终审额度。
[原冷启动账本](../JG-0203-budgeted-complete-review/evidence/cold-events/deepseek-events/events.jsonl)

## 目标与验收

- [x] 从第三次模型请求后的同一快照重放回归创建。保留原任务、项目规则、
  已通过检查和登记的写入路径。
- [x] 用简短的 Fake CLI recipe 表达一次启动与同任务续作，分页断言继续读取
  真实 SQLite 账本。夹具启动条件与被测分页行为独立。
- [ ] 在原剩余预算下用 Flash 生成回归，核对独立评分与两项故障注入。
- [ ] 核对改进能否覆盖完整冷启动，并用原预算实际取得终审。

## 过程与取舍

Flash V19 在已经观察到同目录可运行的 CLI 测试夹具、且当前任务需要分页回归时，
使用现有 Fake recipe 的 Git 初始化、启动参数、验收动作和状态读取。只保留
`verify` 和 `finish` 两项 Fake 动作。内层启动条件使用已知可通过的
`true`，期间修改工作区、续作同一任务、读取真实事件并执行断言。外层提交
继续执行原登记的验证与独立评估。常规回归和搜索测试沿用其原有样例。

## 验证与结果

恢复到原冷启动事件 85 后，工作树源码已经通过三项检查，登记回归尚未创建。
原有 15,817 token 和 20 次工具。旧请求 9,558 字节，预留 4,907 输入。
新版请求 7,492 字节，预留 3,874 输入。两份都只开放登记路径的 `create_file`，
保留原题、项目规则和当前通过回执。离线回放未调用模型。
[对照](evidence/request-replay.json) · [候选请求](evidence/candidate-request.json)

### 纯配方实测

构建 `52b1f7e` 从事件 85 续作。首个请求实耗 1,942 输入和 2,310 输出，
合计 4,252 token，较原第四次请求少 1,044。生成的测试将临时验收字符串借用进
参数列表，编译报 E0716。源码还把 `run` 和 `resume` 的普通 stdout 当作 JSONL，
没有按 `status --json` 读取任务 ID。第二次请求返还空编辑列表，未落盘。
两次实耗共 7,963 token，独立评分 2/6，达到本次两次请求上限后停止。
[真实结果](evidence/recipe-run/results.json)
· [诊断账本](evidence/recipe-run/deepseek-events/events.jsonl)
· [归档校验和](evidence/recipe-run-sha256.json)

### 提供已执行的 Rust 启动示例

用一段可编译的启动代码取代纯 JSON 配方。它持有验收 JSON 的字符串、
弃用启动输出、从 `status --json` 取得任务 ID，在同一工作树写文件后续作。
在原实现快照中按原样编入临时 Rust 测试，`status --events` 返回同一任务的
两个不同 Run。分页过滤、游标、限制和未知 Run 的业务断言继续由模型编写。

离线请求为 8,814 字节，输入预留 4,535。与控制请求相比保留同一登记路径、
三项通过回执和全部任务约束。 [启动测试回执](evidence/smoke-summary.json)
· [启动测试断言](evidence/smoke-test-suffix.rs)
· [实际请求体](evidence/checked-launch-request.json)
· [预算回放](evidence/checked-launch-replay.json)
