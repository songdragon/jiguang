# JG-0202 预算收紧时交付质量修复和回归

[任务索引](../README.md)

## 背景与原因

[JG-0201](../JG-0201-ground-cross-layer-behavior-repair/README.md) 的 Flash 补丁通过
原题公开和独立行为检查。严格 Clippy 发现调用参数超限，规定的集成回归还缺失。
终态时余额 3,346 token，下一条请求的输入估算和输出预留之和超过余额。

## 目标与验收

- [x] 用当前补丁和实际用量复盘实现、回归、校验及终审的预算消耗，找出可以提前保留的额度。
- [x] 用离线重放核对早期调查复用和已定位编译修复的输出预留。
- [x] 复用固定题目、权限与独立验收，验证源代码质量和可运行回归，并检出两个原有反例。
- [ ] 在原任务预算下通过终审并取得真实 `Completed`。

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

后续续作将同一调用位置的缺失类型和参数数量错误合并。编译器指向的模块、调用
和选项类型均从当前源码核实后，修复才收束到定义文件。原调用作为只读证据，
在定义文件中补齐与该调用匹配的类型和方法。编译器填充的行号空格按其诊断格式解析。

本轮两次真实运行共 19,280 token。吉光本身通过格式检查、严格 Clippy 和锁定依赖
的全工作区 294 项测试，Fake 20/20、恢复 4/4。冻结的桌面基准已复用，候选的质量、
回归和终审仍在进行。 [Fake 验收](evidence/fake.json)

### 跨文件编译与回归续作

事件 85 的同余额离线请求均可重放。压缩请求继续只开放 `inspection.rs` 编辑。
只提供调用和编译诊断时，模型把 `limit` 误写成了 `Option<u64>`。补充实际
存储方法的签名后，模型正确使用 `Option<u32>` 和现有分页方法。
[无依赖签名的请求](evidence/grouped-call-request.json)
· [有依赖签名的请求](evidence/grouped-call-dependency-request.json)

| 真实续作 | 消耗 token | 证据 |
| --- | ---: | --- |
| 合并同一调用的两条诊断 | 7,038 | 生成选项类型，编译报告字段类型不符 |
| 同一检查点补充依赖签名 | 7,788 | 生产代码通过编译、行为和严格质量。创建回归时写入单词占位符，登记回归失败 |
| 用剩余 5,708 token 修复已写入的占位符 | 4,757 | 修复请求可以提交。输出在 2,532 token 处截断，工作区保留原文件 |
| 在质量通过的事件 120 提前给出夹具契约 | 4,920 | 生成完整长度的测试文件。公开和独立行为、格式通过，回归编译失败 |

[首次编译续作](evidence/grouped-call-live/results.json)
· [补充签名续作](evidence/grouped-call-with-dependency-live/results.json)
· [占位修复请求](evidence/regression-repair-request.json)
· [占位修复结果](evidence/regression-repair-live/results.json)
· [提前创建请求](evidence/regression-creation-request.json)
· [提前创建结果](evidence/regression-creation-live/results.json)

登记回归的定向修复额度与实现文件分开计算，每类保持原有次数上限，并继续执行原工具、
验收和 token 限制。Rust 回归创建在写盘前检查空内容和单个裸标识符。吉光自身的分页
集成测试可用内置 CLI 夹具契约。离线重放证明创建时有完整的契约、所需路径与
3,107 输出预留。

最后补丁通过原文件范围检查，独立评分 3/6。两处 E0515 来自返回临时路径的引用，
并有一个未使用参数的警告。源码检查还发现 Git 初始化调用走了吉光的启动器，未产生
有效的工作区证据。真实终态仍为 `BudgetExhausted`，最后余额 2,632 token。
使用可运行的既有 Rust 夹具和提前保留回归修复预算仍是未完成事项。
[最终补丁](evidence/regression-creation-live/deepseek-events/candidate.diff)
· [原回归失败回执](evidence/regression-creation-live/deepseek-events/events.jsonl)

这四次真实续作新增 24,503 token，未重复运行桌面应用。最后构建的 Rust 格式检查、
严格 Clippy 和锁定依赖的全工作区 297 项测试通过。Fake 20/20、恢复 4/4。
[Fake 验收](evidence/regression-creation-fake.json)

### 预算收紧时保留可运行的夹具源码

事件 120 的相同余额回放表明，原运行已读取 `completion_contract.rs`。
直接保留示例时，模型请求占 10,973 字节。保守估算给输出留下 1,937 token，
低于创建文件所需的 2,048，预算器改用抽象夹具契约。该契约未提供实际
的路径所有权、独立 Git 进程和检查退出码的实现。

Flash 定向创建请求移除已观察示例的连续行号，保留实际代码，并合并重复说明。
同一检查点的请求保留 2,481 字节夹具源码，有初始化、脚本写入和状态读取，
只允许创建原登记文件。请求共 9,235 字节，在原 7,552 token 余额下
预留 4,746 输入和 2,806 输出。完整示例无法继续缩减时仍可回退到夹具契约。
[离线请求对照](evidence/observed-fixture-request.json)

在原基线工作树上执行 `cargo test -p jiguang-cli --test completion_contract --locked --offline registered_acceptance_command_can_be_corrected_to_verify_in_the_same_run`，
示例夹具通过。新构建通过格式检查、全工作区严格 Clippy 与 298 项测试。

构建 `bc4e223` 在同一事件 120 续跑一次，沿用 7,552 token 和 13 次工具额度。
模型消耗 2,487 输入与 2,452 输出 token，写入后运行了授权的 formatter 和登记回归。
生成的代码沿用了持有路径的字段和独立的 Git 初始化。登记回归仍报 E0308，
验收 JSON 字符串与 Fake `verify` 动作被混入同一向量。源码还错误读取了
顶层 ID，测试尚未执行到这些断言。下一请求需要预留 3,406 输入与 1,024 输出，
实际剩余 2,613 token，终态 `BudgetExhausted`。公开行为、独立行为、格式通过，
独立总分仍是 3/6。该结果说明示例源码进入了实际请求，完整回归交付仍未通过。
[构建清单](evidence/observed-fixture-live/manifest.json)
· [实跑账本](evidence/observed-fixture-live/deepseek-events/events.jsonl)
· [生成补丁](evidence/observed-fixture-live/deepseek-events/candidate.diff)
· [独立验收](evidence/observed-fixture-live/deepseek-events/judge.log)

后续回放应核对可执行调用示例和返回字段。已观察到的构造函数说明了如何启动 CLI，
还需要保留调用方怎样分开传递 argv 与 Fake 动作，并从实际响应中获取 Task 和 Run ID。
回归失败后优先保留失败位置和相关调用约定，为一次定向修复预留输入及输出。
桌面结果沿用冻结基准。本轮新增真实用量 4,939 token，离线 Fake 20/20、
中断恢复 4/4，误报完成 0。
[验收结果](evidence/observed-fixture-fake.json)

### 区分 CLI 参数、脚本动作和回执

创建请求用可编译的调用演示将 `--accept` 字符串留在第一个参数，
将 `verify("behavior")` 留在第二个参数。保留 `status["task"]["id"]`
的实际读取方式。两次启动使用同一个仓库和验收，并改变独立文件触发新 Run。
在固定基线的隔离副本中，用原夹具和提示里的调用执行 Fake 测试。两次启动都成功，
从 JSONL 得到两个不同的 Run ID，并观察到无 Run ID 的任务事件。

从事件 120 离线回放。请求保留原夹具源码，只开放创建原登记文件。
输入预留 4,906，输出预留 2,646，沿用原 7,552 token 与 13 次工具额度。
[离线证据](evidence/typed-launch-request.json)

构建 `4228476` 从同一检查点实跑一次，消耗 2,562 输入与 2,318 输出 token。
Flash 分开了 argv 和 Fake 动作，正确取得嵌套 Task ID。独立检查从 3/6 提升
到 4/6，编译、格式、公开行为和独立行为通过。登记回归报错是运行时失败。
测试把相同字节写回原文件，第二次启动报告当前工作区已通过验收。严格 Clippy
还报告了一个多余的 `mut` 和两处可合并的嵌套判断。

错误栈定位到夹具内第 61 行，并记录了第 151 行的实际续跑调用。恢复读读取
第 1–103 行，遗漏了实际调用和三条 lint 的位置。余额为 2,672 token。最后尝试
组装的请求估算需要 6,889 输入 token，真实终态仍是 `BudgetExhausted`。
新的恢复方案需要优先使用调用栈指向的测试位置和当前 lint，保留必要的登记验证额度。
[构建清单](evidence/typed-launch-live/manifest.json)
· [实际输出与用量](evidence/typed-launch-live/deepseek-events/events.jsonl)
· [生成补丁](evidence/typed-launch-live/deepseek-events/candidate.diff)
· [独立验收](evidence/typed-launch-live/deepseek-events/judge.log)

本次新增真实用量 4,880 token，桌面基准继续沿用归档。格式检查、严格 Clippy、
锁定依赖的 298 项 Rust 测试通过。Fake 20/20、中断恢复 4/4，误报完成 0。
[离线验收](evidence/typed-launch-fake.json)

### 同时修复续跑失败和当前 lint

从事件 142 续作，沿用 2,672 token 和 7 次工具额度。登记回归的实际诊断表明
当前工作区已通过验收，调用栈同时记录了出错的辅助函数和续跑调用。
恢复读取用一次请求覆盖第 111–162 行，模型只收到调用与当前 lint 所需的连续
片段。回归的编译警告补足严格 Clippy 预览裁掉的 `unused_mut` 行。

该请求保留项目约定、显式任务约束和续作输入，编辑只限于已经读取的登记文件。
只缩小读取范围仍需预留 3,035 输入与 768 输出。压缩重复题面并裁剪传输的源码后，
预留降到 1,823 输入与 848 输出。离线替代回复验证了一次读取、一次编辑和五次
登记检查都能放入原来七个工具槽。最终五项登记检查均通过，后续终审仍需要更多输入额度。
[离线回放及区别记录](evidence/resume-repair-request.json)

构建 `b2c5ffc` 从同一检查点真实续作，实耗 1,623 输入与 403 输出 token。
Flash 用一次编辑补上实际工作区变化，修复三个 lint。五项登记检查都在最终快照
上通过，独立检查从 4/6 提升至 **6/6**。生成回归检出原来的两个故障注入，
覆盖首个 Run 限制和未知 Run 回退。原题分页的独立分数和故障注入表现与冻结
桌面结果一致。评分与两个反例均使用同一个补丁 SHA-256。
[独立评分](evidence/resume-repair-live/deepseek-events/grade.json)
· [反例回执](evidence/resume-repair-live/mutation-results.json)
· [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

该分支从事件 142 继续，逻辑任务累计消耗 25,354 token，剩 646。七个工具槽
用完时五项检查均通过。终审预检需要估算输入 10,860 与至少 128 输出，无法发送，
吉光保留 `BudgetExhausted` 终态。按原预算完成的剩余问题在终审准备阶段。
后续回放需要保留实际改动和当前验证证据，同时在实现阶段给终审留出额度。
[实际账本](evidence/resume-repair-live/deepseek-events/events.jsonl)
· [构建与余额](evidence/resume-repair-live/manifest.json)
· [实际补丁](evidence/resume-repair-live/deepseek-events/candidate.diff)

本次新增真实用量 2,026 token。格式、严格 Clippy、锁定的全工作区 299 项测试通过。
Fake 20/20、中断恢复 4/4，误报完成 0。
[离线验收](evidence/resume-repair-fake.json)

[JG-0203](../JG-0203-budgeted-complete-review/README.md) 接续终审请求压缩和预算预留。
