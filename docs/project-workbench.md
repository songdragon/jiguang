# 吉光项目工作台

[产品愿景](vision.md) · [架构图](architecture.md) · [源代码分工](repository-layout.md) · [验收结果](tasks/JG-0343-behavior-discovery/README.md)

## 每天从哪里开始

吉光按 Git 工作树保存工程记录。已有 Codex 用户可以留在原来的编辑器与 Codex 中，只在需要时使用 `today`、`why` 和 `verify`。要把同一份依据自动放进本轮原生请求，可进入吉光内置的白泽工作台。

```sh
cargo build --locked
target/debug/jiguang today
target/debug/jiguang project trace requires_solution_workflow
target/debug/jiguang project suggest crates/jiguang-core/src/task.rs
# 检查样例中要运行的命令、发送给模型的描述及路径后再登记
target/debug/jiguang project register .jiguang/project.json
target/debug/jiguang today
target/debug/jiguang project why crates/jiguang-core/src/task.rs
target/debug/jiguang project impact crates/jiguang-core/src/task.rs
target/debug/jiguang project brief impact
target/debug/jiguang project verify impact
target/debug/jiguang project history impact
```

无须登记即可使用 `today`、`project index`、`project trace`、`project impact` 和 `project suggest`。它们在本地读 Git 和文件，不启动模型或运行测试。登记后 `today` 还会显示验收、引擎、预算和已失效的映射。机器读取已登记状态用 `project status --json`。优先检查未对账回合，其次处理当前失败、检查环境故障、缺失的验收和未覆盖的改动。未登记的文件明确标出。项目存在未提交的旧改动时，Git 视图包含它们，不能据此判断哪位执行者写了哪些行。

### 从一个陌生函数开始

1. 输入 `project trace <名称>`，也可以用仓库相对路径或 `'路径#模块::名称'`。先看定义行号、可能的调用方、测试和文档章节，再看相关路径的近期提交。Git 记录限前 8 条路径、每条最多 5 次提交，提交说明只能当线索。
2. 输入 `project impact <路径>`。`direct`、`downstream` 和 `unmapped` 依照用户登记的路径和行为依赖计算。`advisory` 单列语法推断。被推断关联的路径仍可能在未覆盖清单内。
3. 输入 `project suggest [路径或符号]`。按照 Cargo 包、模块声明及目标生成带 `--lib`、`--bin` 或 `--test` 和 `--exact` 的 JSON 草案。先核对测试名、实际覆盖、目标、决策与路径，并合入自己的定义。`register` 用整个文件创建当前版本，没有自动合并。草案本身不会修改文件或授予权限。

索引读取 Git 可见的普通 Rust、Cargo.toml 与 Markdown 文件，单文件至多 1 MiB。缓存按内容摘要复用，扫描前后快照不一致就要求刷新。关联来自语法树、依赖方向、显式文档引用和文件名。重名、超过限制及解析失败会降低覆盖，查看 `ambiguous` 和 `incomplete`。未做编译器级类型推导、宏展开或自动裁决需求矛盾。

### 从一次改动找到测试

直接在 Git 根目录执行，不需要预先登记。CLI 和终端工作台 `/project` 都显示至多三个不同的建议检查。首屏优先展示能定位到调用或路由的建议，同一证据等级再按风险和分数排序。完整 JSON 保留按风险查看的顺序。

```sh
jiguang project discover --summary
jiguang project discover --base HEAD~1
jiguang project discover --path crates/jiguang-core/src/completion.rs
jiguang project why crates/jiguang-core/src/completion.rs --recommendations
```

默认比较当前 HEAD、索引和工作树。对干净项目会先看入口和已保存的关联。`--path` 聚焦单个文件，未变化时查看其全部实现符号。`--base` 选择已存在的提交。`--production-only` 去掉本次新增或修改测试的排序加分，便于核对生产代码本身能找到哪些测试。

完整 JSON 中 `paths` 提供变化符号、登记匹配原因、参考文档及缺口，`groups` 提供建议 ID、源码位置、推荐依据、精确命令、测试条件和断言数。`by_check` 汇总引用同一命令的多个 ID，可一起预览。`changed_tests` 列出识别到的测试变动，`previous_failures` 指向当前登记版本最近两次记录中的失败序号。已有项目也可在 `project review` 的 `recommendations` 中查看。建议不影响现有 `project gate` 的退出码。

**先保留线索。** 用实际 ID 替换下方占位值，多个 ID 以逗号分隔。如果发现时使用 `--base` 或 `--path` 等选项，后续操作也应使用相同选项。

```sh
jiguang project discover --select ID1,ID2 --decision saved
```

`saved` 优先保留，`dismissed` 排除，`deferred` 暂缓，`reset` 撤销当前选择。仅写本机的 `associations.sqlite3`，不会登记或执行命令。同名测试的断言、条件和实现摘要变化后会提示复查。内容未变且能唯一定位的实现文件移动可以沿用选择。明确更换测试选择器需要重新确认。

**需要长期复验时再登记。** 以下第一条命令输出拟合并的完整定义、增量和确认摘要。核对具体路径、行为表述、构建目标和命令，确认后第二条命令才会写本机登记。不要让脚本自动回填确认摘要。

```sh
jiguang project discover --select ID1,ID2
jiguang project discover --select ID1,ID2 --confirm REVIEWED_DIGEST
jiguang project verify changed --pending
```

单独的 `--select` 只生成预览。同一精确检查只登记一次。确认绑定工作树、候选快照、基准、原登记版本和完整定义。工作树已变、存在未修复写入或尚未对账的执行时，先处理原任务。登记后需在当前快照实际复验，新版本需单独授权引擎与自动复验。不会自动更改团队的 `.jiguang/project.json`。没有受影响的登记项时，可指定检查 ID 进行复验。

`linked` 表示可定位的语法调用或 HTTP 路由线索，`candidate` 包含字段、词义和断言等启发式匹配。两者都不证明覆盖。仅建议支持的 Cargo 目标，忽略项、无法确认的条件和跨语言脚本需另行审阅。代码发现不执行 Cargo、构建脚本、测试、Python 或模型。细节与已知漏项见 [JG-0343](tasks/JG-0343-behavior-discovery/README.md)。

## 一次实际工作流

```mermaid
flowchart TD
  Open["打开项目 · today"] --> Read["读当前工作树、登记版本与历史"]
  Read --> Unknown{"上一次派发是否已结束"}
  Unknown -->|未知| Hold["保持只读 · 人工核对准确回合"]
  Hold --> Read
  Unknown -->|已确认| Why["why / impact · 找到直接行为和下游"]
  Why --> Select{"选择本次操作"}
  Select -->|只复验| Verify["本机隔离检查"]
  Select -->|原生工具| Native["/work · 补项目简报，保留原生会话"]
  Select -->|内置循环| Engine["/work 或 run --project · 登记约束与检查"]
  Native -->|获准且本轮成功| Verify
  Native -->|未预授权| Manual["显示未复验 · 等待显式 verify"]
  Manual --> Verify
  Engine -->|实际 verify 工具| Judge["校验版本、快照、命令、退出状态与测试证据"]
  Verify --> Judge
  Judge -->|代码变化| Read
  Judge -->|检查失败| Repair["交还复现入口与失败状态，选择修复"]
  Repair --> Select
  Judge -->|受阻| Env["排查命令、沙箱、超时或零测试"]
  Env --> Verify
  Judge -->|已登记行为通过| Review["查看未映射改动与差异，人工审阅"]
```

例如，核心库发生改动时，`project impact` 会把声明依赖它的 CLI 行为列入下游。库测试通过仍可能缺少命令入口。应为该入口独立登记可复现的行为命令。补上入口后，代码指纹发生变化，旧的库测试转为过期。在同一新候选上复验两者后，用户方可据此审阅。

## 项目定义与信任边界

[仓库内的示例](../.jiguang/project.json)只登记了任务格式、原生会话引用序列化和影响传播三条行为。可以从它开始扩充。示例可以在 Git 中评审，实际生效的是最近一次明确登记到本机的副本。切分支或修改样例都不会静默授予新命令权限。检查 `project show`，重新登记确认修改。相同内容复用版本号，新内容生成新版本，`project show 1` 可追溯旧决策。

| 字段 | 用途 |
| --- | --- |
| version / objective | 格式版本固定为 1，目标说明为什么维护这些行为 |
| behaviors[].id | 稳定行为标识。保留 all 和 changed 作为选择器 |
| requirement / decision | 用户可观察的要求和历史取舍，均会进入选定任务的简报 |
| paths / references | 仓库相对文件或目录及依据文档。目录按路径段匹配。只传递路径引用，不自动发送全文 |
| depends_on | 依赖的行为 ID。反向遍历至所有受影响者，记录第一条传播原因，循环只访问一次 |
| argv | 精确的命令参数数组。必须实际验证需求。使用已审阅、可信的程序和测试输入 |
| cargo_test | 可选的 Cargo 测试全名。适合配合 --exact 使用，防止测试重命名后仅凭退出码通过 |
| timeout_seconds | 本地或原生回合结束后每项复验的时限，默认 300 秒。内置循环沿用其运行预算 |

默认的 `project impact` 汇集未暂存、已暂存及未忽略的新文件，移动前后的路径都参与匹配。带路径时只模拟所给范围。`why` 显示匹配行为与下游的完整登记内容。只有显式登记的行为参与选择和验收。行为归属也不会扩大读写或模型权限。

选择器可以是单个 ID、`all` 或 `changed`。最后一种仅选择当前直接及传递受影响的已登记行为。空选择会报错。只验证一部分时，退出成功只代表所选检查通过。任何未映射改动都需要额外审阅。

## 两条执行路径

### 原生会话

```sh
# 默认打开终端工作台，自动连接或启动本地服务
target/debug/jiguang workbench
# 也可在独立终端运行服务
target/debug/jiguang daemon
```

升级时先等在途任务结束，再用同一版本重启守护进程和客户端。`workbench ask` 默认从调用者的当前目录确定 Git 根目录，`--path` 的相对路径也在客户端解析。服务端 `/workspaces` 只接受绝对目录。客户端在创建会话前核对服务返回的项目根目录。

自动化脚本应同时读取 JSON 和退出码。收到结构化回执时，`turn_status` 为 `completed` 返回 0，`failed` 返回 1，`canceled` 返回 130，结果未确认或缺少可识别状态返回 3。吉光入口的参数或调用错误返回 2。遇到未确认结果先核对原回合和工作树，避免重复写入。退出码 0 只表示回合完成。项目检查见 `project_checks`，交付判断用 `project gate`。

保留原有白泽会话、路由、权限、上下文管理、交接、配置和适配器。原生交互按实际入口运行，Codex 使用 app-server，Antigravity 与 OpenCode 使用各自已支持的命令行能力。不能由此推断桌面应用已接入。TUI 中 Tab 选择原生目标或内置吉光，Ctrl-H 预览交接，Ctrl-Y 确认，Ctrl-X 停止当前执行，F1 查看帮助。原生会话依赖厂商可用性及登录状态。

| TUI 输入 | 结果 |
| --- | --- |
| `/project` | 本地读取当前项目状态，零模型请求 |
| `/project trace requires_solution_workflow` | 查看源码和测试线索，不发送给执行者 |
| `/project impact` | 预览名为 impact 的登记行为简报。这里的 impact 是示例 ID |
| `/work impact 修复目录名称误匹配` | 将该行为的目标、依据、路径、复现命令和最近检查状态纳入现有上下文预算，再交给当前选定的执行者 |
| `/work changed 修复受影响的回归` | 在派发前冻结本轮选中的 ID。执行期间产生的新影响在下次状态查询可见 |
| 普通消息 | 原生执行者沿用会话策略，不附加工程简报。内置吉光只接受明确的 `/work` |

从 Git 根目录启动。原生路径不发送原始验收日志作为项目简报，登记文本和命令会发送给选定执行者，切勿在定义中放密钥。工具自身可以读取的文件继续取决于原生策略。启用旧版白泽服务时，客户端会拒绝新项目指令，避免误发。

显式执行 `jiguang project register .jiguang/project.json --verify-after-work` 才允许本地守护进程在成功的 `/work` 回合之后，运行本轮选中的已登记检查。再次登记去掉该开关即关闭。原生命令策略为 deny 时仍跳过。状态显示执行者是否成功、哪些行为检查通过，两者分别记录。不会为失败自动新增付费模型回合。用户可查看 `/project` 并明确要求下一轮修复。

### 让内置引擎接手同一会话

```sh
# 仅在已登记的可信工作树上授权。脚本使用已审阅的绝对路径
target/debug/jiguang project engine enable --fake-script /absolute/path/to/actions.json
target/debug/jiguang project engine show
target/debug/jiguang workbench
```

在原生会话里确认目标，再按 Tab 选择 `jiguang` 并输入 `/work impact 验证路径边界`。离线样例脚本可保存为以下 JSON，仅适用于示例定义。

```json
[
  {"action":"tool","call":{"tool":"verify","criterion_id":"impact"}},
  {"action":"finish","message":"检查结束。"},
  {"action":"finish","message":"检查结束。"}
]
```

守护进程复用当前主会话的目标、约束和已送达记录。一次内置派发用本轮 ID 作为吉光任务 ID，单独保留工具与模型账本。执行者必须在当前候选产生符合登记内容的检查回执。引擎已经执行的检查不会因 `--verify-after-work` 再跑一次。切回 Codex 时沿用原生会话引用并补充新进展。重新选择执行者不会自动发起请求。

每个登记版本单独授权内置引擎。`enable` 允许显式工作请求使用该模型、工作树编辑工具和已登记检查，未授予任意 shell。`deny` 策略仍然有效。`project engine disable` 撤销该授权。变更模型可在两轮之间重新 `enable`，下轮获得新任务，主会话和项目历史保留。需要精确恢复旧任务时，用 `status <回合ID>` 核对再用 `resume <回合ID>`，授权、模型和项目版本仍需匹配。

恢复工作台的 `evt_` 任务时，执行策略也必须匹配。每次调用只允许 `--max-runs 1`，一个 Run 内可以有多次模型请求和工具调用。上次设置、本次命令行与当前授权取更严格的限制，涵盖单轮步数、工具数、时限、单次请求超时和输入输出上限、已配置的上下文窗口以及任务 token 上限。任务累计用量继续从账本读取，不能通过恢复重置。计量范围变化时应启动新的 `/work`。独立 CLI 任务仍可按原规则自动续跑。

### API 价格与停机条件

工作台内使用远端模型必须同时提供本机审阅过的价格文件。下例是虚构单价，仅演示格式。金额是币种单位的十亿分之一，单价按每个 token 计，缓存写入按普通输入计。`currency` 为三位大写字母，累计限额与普通输入、输出单价为正整数，缓存读单价非负且不超过普通输入。

```json
{"currency":"USD","limit_nanos":1000000000,"input_nanos":3,"cached_nanos":1,"output_nanos":5}
```

```sh
# 替换为真实审阅过的费率。只选择需要的配置，下一次 /work 才会请求模型
target/debug/jiguang project engine enable --provider deepseek --protocol messages --model deepseek-v4-flash --pricing "$FLASH_RATES"
target/debug/jiguang project engine enable --provider bigmodel --protocol messages --model glm-5.4 --pricing "$GLM_RATES"
target/debug/jiguang project engine billing
```

由服务进程读取凭据，勿把密钥放在模型 URL、价格文件或项目简报中。授权时可附加 `--max-steps`、`--max-tokens`、`--timeout` 等限制。内置 `workbench ask` 沿用引擎时限，显式 `--timeout-seconds` 可缩短它。原生入口仍默认 120 秒。每次请求在任务账本事务中预留金额。计价输入取最终请求字节数与输入 token 预估的较大值，按普通输入价，再加上最大输出费用。上下文准入仍按模型策略计算。收到用量后按输入、缓存读取和输出分开结算。

同一工作树按币种累计，切换模型不会清账。余额不足在发送前拦截。任意币种有缺失回执，先停止新的工作台付费请求。核对厂商账单后，按 `billing` 列出的标识执行 `project engine settle <任务ID> <请求序号> --actual-nanos <确认金额>`。同一数值重复确认不重复记账。实际费率、分段定价和服务端额外计量可能与估算有差异，账本只按给定价格计算。该限额不涵盖独立 CLI 新任务或原生订阅。

### 独立启动吉光

```sh
# 下例会请求使用者指定的 API。离线使用 --fake-script <file> 替换模型参数
target/debug/jiguang run "修复目录名称误匹配" --project impact --model "$JIGUANG_MODEL"
target/debug/jiguang status
```

命令保留 `--constraint`、预算、模型和权限设置，项目检查与任务文件、手工检查互斥。模型仍自行选择如何探索、修改和复验。项目层只接收当前调用中新产生且与原登记一致的结构化证据。重新登记、另行修订任务或直接使用旧的普通任务不会把其结论移植成当前项目通过。原生工具可通过下一次 `/work` 读取这些状态。独立命令不创建白泽会话。

## 复验和交付

```sh
target/debug/jiguang project verify --pending
target/debug/jiguang project review
target/debug/jiguang project gate
```

内置自适应循环编辑已有空文件时，先读文件，再以其 SHA 和一条空 `old` 的 `apply_patch` 初始化。不存在的文件使用 `create_file`。纯检查任务无需人为制造改动。只要求收尾且未开放工具时，额外的工具调用会被记录为跳过，不执行。

`all_registered_passed` 只说明登记的检查通过。旧代码也可能满足检查。若内置任务出现未修复的源码写入失败或冲突，`project review` 会在 `unresolved_edits` 列出相应任务 ID，`gate` 给出数量。用 `status <任务ID>` 核对，再 `resume <任务ID>` 修正。已取得文件版本的目标需要有后续同路径的实际改动。内容不变的写入、其他任务成功或单独重跑检查都不能消除该记录。修正后需在新快照复验。该记录按登记版本和任务保存，升级时不会扫描所有旧账本补录。

普通 `verify` 强制重跑。`--pending` 只跳过当前同版本、同快照上已经通过的选择项。`review` 不执行模型或测试，显示候选快照、各项结论、复验命令、来源、未覆盖路径、费用和下一步。工作台保留上次执行摘要，外部修改后应通过 `/project` 刷新。`ready_for_review` 意味着当前登记项都有依据且没有未映射的变化、待核对回合或未修复的写入。代码归属仍需审阅者判断。

`gate` 输出不含源码、命令或日志的 JSON。当前工作树锁可用、快照稳定、所有登记项均通过、无未映射改动、未决回合及未修复写入时才返回 0。可在同一隔离环境的 CI 步骤中先登记、复验再运行门禁。

### 审阅包含已提交修改的分支

默认按 HEAD 检查本地变化。若要覆盖已经提交的代码，在以下四个命令中指定同一个基准提交。示例检查上一次提交以来的变化。评审整个分支时可将第一行换成 `BASE=$(git merge-base origin/main HEAD)`，并确认目标分支和历史在本机可用。

```sh
BASE=$(git rev-parse HEAD~1)
target/debug/jiguang project impact --base "$BASE"
target/debug/jiguang project verify changed --base "$BASE"
target/debug/jiguang project review --base "$BASE"
target/debug/jiguang project gate --base "$BASE"
```

每条命令把基准解析为完整提交 ID，合并基准到索引、索引到工作树的变更和未忽略的新文件。改名同时检查旧路径和新路径。无效基准直接报错。`impact` 的手工路径与 `--base` 互斥。吉光不自动选择分支分叉点。`verify changed` 仅运行受影响项，门禁仍要求所有登记项在当前快照通过，缺少其他证据时用 `project verify all --pending` 补齐。

## 证据和恢复

- 项目状态在 `JIGUANG_DATA_DIR/<工作树根路径摘要>/engineering.sqlite3`。未指定时使用吉光原有 XDG 数据目录。CLI 的 `--data-dir` 仅覆盖该命令，工作台需让服务进程使用同一 `JIGUANG_DATA_DIR`。合并版复用白泽策略，默认监听 `127.0.0.1:7879`，可在服务与客户端统一设置 `JIGUANG_WORKBENCH_PORT`。会话及草稿在吉光数据目录下的 `workbench/`。独立白泽的 7878 服务及旧数据库保持原样，不自动导入。服务拒绝带 Origin 的请求，只面向可信单用户本机，没有多用户认证。
- 验收绑定项目版本和 Git 快照。包含 HEAD、索引、受控文件和未忽略的新增文件。外部编辑、暂存和新提交都会导致旧记录失效。没有为所有外部工具链、忽略文件和机器环境建立完整指纹，环境变化后应主动复验。没有跨主机复用证明。
- `project history [ID]` 保留本地时间、来源任务或回合、快照、检查输出摘要、产物引用和结构化回执。最近两次同规则下由通过转失败标为 Regressed，反向为 Recovered，规则变更标为 DifferentRules。它们描述观测差异，不能单独证明是哪次提交引起的。
- `project verify` 和原生自动复验在 macOS 使用系统沙箱，在 Linux 要求 `/usr/bin/bwrap` 和允许创建隔离环境的内核策略。Linux 分支尚待真机验证。候选副本只读、输出目录独立、禁用网络，不注入模型 Key。宿主读取权限仍取决于原沙箱，只对可信测试使用。无相应隔离能力时阻断，不静默转为普通 shell。通过的语义依赖验收命令本身是否正确，普通命令的退出码无法证明真实业务覆盖。
- 受管执行者共用工作树文件锁。工作台受管执行在启动前记录确切 ID。进程失联或守护进程重启后，如果标记未结算，先核对原生进程和磁盘，再执行 `jiguang project reconcile <精确回合ID> --confirmed-stopped`。若白泽会话也处于不确定状态，还须在原会话执行 `/reconcile <精确回合ID>`。两种核对都不重发、不改业务文件。外部编辑器与独立启动的工具不受此锁控制。
- 证据只说明指定候选上已登记的行为。未映射的改动、独立评分、代码审阅、提交和推送各自保留边界。
