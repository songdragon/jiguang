# JG-0202 预算收紧时交付质量修复和回归

[任务索引](../README.md)

## 背景与原因

[JG-0201](../JG-0201-ground-cross-layer-behavior-repair/README.md) 的 Flash 补丁通过
原题公开和独立行为检查。严格 Clippy 发现调用参数超限，规定的集成回归还缺失。
终态时余额 3,346 token，下一条请求的输入估算和输出预留之和超过余额。

## 目标与验收

- [x] 用当前补丁和实际用量复盘实现、回归、校验及终审的预算消耗，找出可以提前保留的额度。
- [x] 用离线重放核对早期调查复用和已定位编译修复的输出预留。
- [ ] 复用固定题目、权限与独立验收，验证源代码质量、可运行回归和真实终态。

## 过程与取舍

以 [行为已通过的运行账本](../JG-0201-ground-cross-layer-behavior-repair/evidence/with-invocation/deepseek-events/events.jsonl)
和 [独立检查](../JG-0201-ground-cross-layer-behavior-repair/evidence/independent-diagnostics.json) 为起点。
保留原桌面成绩、独立评分范围与任务预算。

状态停在 3,346 token、4 次工具调用。写入缺失的集成回归会改变快照，原检查在最终
快照上的交付至少需要 1 次创建与 5 次登记验证，另有未修复的 Clippy 报告。将对比
前移到第一次 SQLite 改动后的事件 41，沿用该处原余额 18,308 token 和 35 次工具，
检查能否通过减少重复调查节省交付额度。

CLI 分阶段观察按路径确认有效性。存储层编辑可以沿用 CLI 目录中的原搜索、声明、分派
和调用源码。同目录编辑使目录搜索失效，单文件编辑或较新指纹只使对应源码失效。
提示模型将相关 CLI 参数作为同组选项传递并完整接通调用。公开行为已通过时可以按
既有工具余量条件先发现登记的质量问题，最终仍在交付快照上重验。

## 验证与结果

同一事件 41 复验中，准备首个模型请求的工具调用从 8 次降到 4 次。复用的请求包含
CLI 分派、处理函数和当前依赖签名，首次重新读取只涉及已改动的 SQLite 文件。
实际构建 `6fa5599` 接通调用并通过编译，不过两处已知缺口仍在。字段绑定请求实耗
5,242 输出 token，后续 SQLite 修复达到输出上限。此次运行共耗 16,627 token，
待交付回归仍缺失。 [离线请求](evidence/initial-cli-replay.json)
· [真实账本](evidence/retained-source-live/deepseek-events/events.jsonl)

从该运行事件 74 用 16,149 原余额重放。已观察源码与可编辑版本齐全时，Flash 的
字段绑定修复要求原生工具调用、关闭思考并将输出上限设为 2,048。
新构建 `b5c171e` 在相同检查点真实执行一次并确认写入，实耗 2,378 输入和
275 输出 token。原同检查点调用实耗 2,397 输入和 5,242 输出。模型建立了
`EventQuery` 的调用，但此请求的编辑范围只允许调用方，定义和旧参数表尚待一起修复。
受控运行按一次请求上限停止，剩余 13,496 token。终态未通过原验收。
[预留与工具协议](evidence/binding-request.json)
· [真实输出](evidence/bounded-binding-live/results.json)
· [编译回执](evidence/bounded-binding-live/deepseek-events/events.jsonl)

本轮两次真实运行共 19,280 token。吉光本身通过格式检查、严格 Clippy 和锁定依赖
的全工作区 294 项测试，Fake 20/20、恢复 4/4。冻结的桌面基准已复用，候选的质量、
回归和终审仍在进行。 [Fake 验收](evidence/fake.json)
