# JG-0073 两道自开发同题的独立验收

[任务索引](../README.md) · [写后结案实验](../JG-0072-final-verification/README.md)

## 背景与原因

既有同题集中在小型公共库题和一次跨 crate 状态查询。下一轮需要验证吉光对自身仓库的
端到端开发能力，并复核首写前源码发现和写后最后一项验收两个瓶颈。两道任务先固定
起点、可见行为检查和独立验收，再交给桌面与吉光。参考实现与评估结束后才运行的
保留用例均留在待测工作区之外。

## 目标与验收

- [x] 固定两道独立工作树任务。公开行为在原树上分别因缺少分页选项和长行预览漏掉
  命中而失败；项目依赖可离线构建。
- [x] 校验评分器能接受严格工程验收通过的参考实现，并拒绝公开行为仍通过的故意缺陷。
- [x] 恢复 Computer Use 后，先读取 ZCode 原会话的最终反馈，再让 Antigravity、
  ZCode 分别在两份干净树上独立交付。保留实际会话终局和每份补丁的独立评分。
- [x] 把同样的两道题给吉光 GPT-6.2 Sol、DeepSeek Flash 与 GLM-5.4，用同一评分器比较。
  记录可观测到的完整交付、用量、错误结案及最后通过的验收项。
- [x] 将五个配置的结果、失败点和原会话反馈交给两款桌面应用只读复盘，冻结下一轮的比较条件。
- [x] 验收和复盘证据保存后，移除本任务在 ZCode 中用于验证的两个临时项目。

桌面输入、答复摘录、补丁和独立评分已归档。清理时需要在 ZCode 核对临时项目的
工作区路径。JG-0152 复查时 macOS 返回辅助功能未授权（`-25211`）。JG-0154 复查时已可发现 ZCode 窗口，窗口交互接口超时、截图失败，项目路径仍待核对，清理保留为待办。

JG-0190 在 ZCode 核对了两个项目的工作区路径，验证现有任务和补丁与归档一致，再将对应临时目录移入废纸篓。ZCode 的历史会话仍保留。 [清理回执](../JG-0190-regression-repair-reservations/evidence/zcode-cleanup.json)

JG-0191 按项目路径移除了 ZCode 列表中的两条登记，随后复核了列表。 [项目移除回执](../JG-0191-desktop-and-jiguang-review/evidence/zcode-project-removal.json)

## 题目与门槛

| 题目 | 待测改动 | 独立检查重点 |
| --- | --- | --- |
| [事件分页](evidence/events.md) | CLI 按 Run、游标与页长查询 SQLite 事件。保持旧 JSON Lines 格式。 | 真实多任务多 Run，先过滤后限量，游标边界，参数约束，第一页不解码页外事件。 |
| [长行搜索](evidence/search.md) | 保持搜索匹配、范围和计数语义。让有界预览保留首个命中附近的源码。 | 中文与多字节边界、命中在首中尾、同一行多次命中、超长查询、忽略范围和二进制。 |

起点固定为提交 `82e187940ef6aed6758265ebb57a1ae57bc6da10`、Git 树
`458edf5e91293daa36dbc81686e9cb9c6d64c3b5`。每份工作区以独立的浅检出
创建，登记同一组行为、全目标编译、格式和严格质量检查。将成功交付定义为最终补丁
通过独立评分。评分复核改动范围、Lint 豁免、公开行为、保留行为和实跑新增的 CLI
回归，同时重跑全部登记检查。运行状态与补丁评分分开记录，避免将自称完成或服务错误
混入补丁通过率。

吉光三款模型分别使用指定的官方接口，先沿用单 Run、32 请求、46 工具、180,000 tokens、
96,000 字节输入、6,000 输出和 450 秒预算，单请求 80 秒。候选比较时从同一构建仅
改变实验开关。当前五配置各题一次，保留账本、最终补丁和评分。候选的重复配对待独立设定总预算。以每模型
独立交付增加、两题均无回退、零新增误完成为优先。若原流程均通过，报告同题完整交付
的用量和运行阶段差异，结论限定在这两题。桌面运行记录实际模型、权限和可见时间成本；
用量不透明时留空。

## 评分器校验

两份参考实现均通过公开行为、独立行为、全目标编译、格式、严格 Clippy、完整
工作区测试与新增回归。移除分页的 Task 过滤条件后，公开样例仍通过，独立检查
发现跨任务串数据。只显示某行最后一次搜索命中时，公开样例也仍通过，独立检查
发现预览漏掉首个命中。两份故意缺陷都通过编译与工程检查，最终评分拒绝。
参考实现只用于校验评分器，提交中保存题面、检查和回执。
[评分器校验回执](evidence/grader-validation.json)

另复查 JG-0071 留存的两个有效 Flash 样本和一个 GPT 未完成样本。三份账本在首个
已确认写入前，分别有 2、3、2 次成功搜索。可见日志中没有单行预览截断后漏掉字面的
记录。这次长行搜索题提供新的可重复场景。现有超预算案例的已知差异仍在首写之前。
两个 Flash 样本分别经过 9、11 次模型响应，已知输入合计 97,062、119,196 tokens；
该 GPT 样本经过 4 次，已知输入 24,771 tokens。
[历史样本与回执](../JG-0071-remaining-budget-quality-recovery/README.md#干净树的完整任务)

## 桌面恢复与吉光实跑

2026-12-03 恢复 Computer Use，先读取了 ZCode 原会话的最终反馈，再将两道题
分别发到 Antigravity 和 ZCode 的四个干净工作区。Antigravity 使用 Gemini 4
Neon Extra High 与项目原有 Turbo 设置。ZCode 使用 GLM-5.4 最高和变更前确认。
工作中只放行明确属于各自工作区的操作。三款吉光模型的两题也从同一固定树启动。
[ZCode 原会话记录](evidence/zcode-original-feedback.md)

| 配置 | 事件分页 | 长行搜索 |
| --- | --- | --- |
| Antigravity · Gemini 4 Neon Extra High | 独立通过 | 独立通过 |
| ZCode · GLM-5.4 最高 | 独立通过 | 新增回归找不到任务级工件 |
| 吉光 · GPT-6.2 Sol | 162,511 tokens，质量与新增回归未过 | 166,457 tokens，质量与新增回归未过 |
| 吉光 · DeepSeek Flash | 176,151 tokens，首写前耗尽 | 176,004 tokens，首写前耗尽 |
| 吉光 · GLM-5.4 | 已知 99,727 tokens，续跑后无补丁 | 已知 131,090 tokens，续跑后无补丁 |

两款桌面各自的最终工作树与评分摘要已复核。ZCode 搜索的公开与保留行为、
编译和格式通过。测试用例从工作区作用域读取工件时缺少任务层路径，导致严格工程
质量和独立单跑失败。桌面运行、等待授权和计量不同，本轮仅从统一评分比较交付。
[桌面独立评分](evidence/desktop-results.json) · [冻结桌面基准](evidence/desktop-baseline/README.md)

GPT 两份补丁的公开行为、独立保留行为、全目标编译和格式均通过，独立
完整交付均失败。分页首次质量检查已用完 46 个工具额度，Clippy 指出回归里的
切片多余 clone。独立单跑该回归还发现，测试在创建任务之前尝试写 Run 事件。
搜索第一次质量失败时已用 43 个工具，诊断指出三个 API 晚于项目 MSRV 1.89。
模型在同一快照重复质量检查一次，再读同一文件，普通请求随后因预算预检结束。
独立单跑搜索回归还发现，Fake CLI 调用缺少必需的验证登记。
[官方模型与独立评分回执](evidence/official-matrix.json) ·
[分页失败补丁](evidence/frozen/gpt-events.diff) · [搜索失败补丁](evidence/frozen/gpt-search.diff)

DeepSeek 两个首请求 402 分开记录。用户恢复计费后两题各补一次，共 29 请求、
352,155 tokens，输入 341,631、输出 10,524。两题首写前累计 513/2,864 个
已显示编号行与同路径同 SHA 的此前读取重叠，五次读取未增加编号行。历史 2 份
Flash 与 1 份 GPT 回放的相同指标显著更低。该指标只反映工具账本内的源码交集，
不能证明哪些行在送给模型的一轮请求中仍可见。已知至少一个旧样本的重读用于
恢复裁剪移除的 60 行。
[历史源码交集](evidence/historical-overlap.json) · [DeepSeek 用量核对](evidence/deepseek-usage-summary.json)

吉光 GLM-5.4 通过智谱给定的 Anthropic Messages 接口与显式 `GLM_API_KEY`
运行，使用通用 baseline-v1。两个单 Run 原始终局为等待精确授权 `ls crates/jiguang-cli/tests`。
追加该只读授权后，基线适配器因智谱返回未经请求的 thinking 块两次中止。
隔离构建仅在这一端点和指定模型、且未配置私有回放时丢弃可选 thinking 内容，
保留数据流里的工具调用与索引。常规端点和签名模式保持原有检查。
全量格式、严格 Clippy、118 项 Rust 测试、离线 20/20 和中断恢复 4/4 通过。签名
Messages 夹具通过。两题保留原 Task、扣去前次已知
用量和无用量预留继续。终局都是预算耗尽，无有效写入。两题无用量预留分别为
71,092 和 39,254。兼容续跑、权限和上游模型部署的差别限制了与 ZCode 的归因。
[GLM 用量与两次续跑](evidence/glm-matrix.json) ·
[隔离兼容候选](evidence/glm-optional-thinking.diff) · [兼容回归](evidence/glm-compatibility.json) · [端点最小探测](evidence/glm-protocol-probe.json) ·
[智谱官方接入说明](https://docs.bigmodel.cn/cn/coding-plan/tool/claude)

## 复盘与下一轮

ZCode 首选基于当轮源码可见性的重复提示。Antigravity 首选提早执行新回归和严格
质量，从当前快照取诊断。两者都保留工作区变化后的重验和补回被裁源码的重读。
[同一复盘题面](evidence/discussion-input.md) ·
[ZCode 反馈](evidence/discussion-zcode.md) · [Antigravity 反馈](evidence/discussion-antigravity.md)

将新增回归的首次验证提前，作为下一项有真实因果证据的写后实验。调用方已经登记
独立的新回归时，在本 Run 确认写入对应测试文件后，先用现有 Verify 路径执行一次
该回归。以同工作区快照的退出码和诊断为证据，最终仍执行行为、格式、严格 Clippy
与完整质量门。先用当前两份失败补丁验证能更早看到 TaskCreated 和 `--verify`
两个具体故障；候选完整任务采用相同独立评分。只开启这一项调度变化，无改善或
误完成则撤回。

首写前的离线核验已重建恢复后的两条 Flash 账本，29/29 条请求的原字节长度
和 token 预留一致。五次曾完整读过的重读全部恢复了当轮请求中不可见的源码，共
502 行；当前两题没有任何整次读取满足可以安全提示重复的条件。分页和搜索将
近期窗口六缩二后，分别节约 40,375（6.65%）和 45,069（7.36%）字节，仍
有五次读需恢复至少一部分源码。先检查精确源码保留和选择，再评估提示。候选
要用同路径、同 SHA、同一请求中的具体行证明纯重复，覆盖旧 60 行补读、文件
版本变化、断点恢复和 GPT 无同类重读的空操作。

分页回放调用已有模型失败决策构造 InvalidOutput 后的重试反馈。该扩展仅适用于
离线评估。复现沿用 [JG-0071 回放](../JG-0071-remaining-budget-quality-recovery/README.md#首写前精确源码回放)。
[请求可见性数据](evidence/flash-wire-visibility.json) · [回放重试扩展](evidence/flash-wire-retry.diff)

本轮两题每款官方配置各一次。下一项消融先过离线和冻结补丁门。付费对照从每款
每题一个样本开始，控制与候选采用同一实验预算。按每模型另报首写、完整独立交付、
误完成和复验结果。对照和候选合计用量由批次上限约束。新样本中只有实际独立交付
增加才能确认编码效果提升。

首写方向进入 [JG-0074](../JG-0074-source-before-history-trim/README.md)，先离线测量
消息投影与 token 预留。写后方向进入 [JG-0075](../JG-0075-early-registered-regression/README.md)，
在现有验证路线上提早获得新增回归诊断。

## 冻结桌面基准

后续候选直接比较冻结的四份桌面补丁与独立评分。候选仅运行吉光，
比较时继续用固定题面、起点、验收脚本和保留用例。桌面原始输入和
输出捕获位置、完整度及校验方法见 [基准说明](evidence/desktop-baseline/README.md)。

同一 `023c56b` 候选从干净树复跑两道原题的结果、实际用量和部分补丁诊断见 [JG-0091](../JG-0091-clean-tree-matrix/README.md)。

## 用法

[prepare](evidence/grade.py) 的参数为 `prepare --task events|search --case CASE`。
它产出工作区、`task.txt` 和 `criteria.json`。桌面使用完整的 `task.txt`，
吉光将同一文本作为任务目标并通过 `--accept` 登记四项。用
[public_checks.py](evidence/public_checks.py) 的 `behavior --case CASE`
可单独验证起点。评估员在工作完成后用 `grade.py judge --case CASE` 冻结补丁并
返回 `candidate.diff` 与 `grade.json`。独立用例见 [holdouts.py](evidence/holdouts.py)。
