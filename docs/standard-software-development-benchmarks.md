# 标准软件开发评测集调研与第一阶段接入建议

查询日期：**2026-12-04，Asia/Shanghai**。对象是吉光的 CLI 与仓库工具链。

本文只做来源核对和接入设计。没有安装评测依赖、拉取容器镜像、运行模型、运行评测、启动桌面 agent、提交或推送；没有吉光在下述标准集上的实测成绩。文中的题量、预算和样本数分别标明为上游事实、上游自报或本项目建议。

## 1. 第一阶段选型

**先接 SWE-bench 的独立补丁打分链，以 Multilingual 的 Rust 任务贴近吉光，用 Verified 做兼容与历史回归；再用 SWE-bench-Live 的固定时间切片检查较新问题上的表现。重构和终端分别报告。** 不用一个总分概括这些能力。

| 层 | 选择与用途 | 第一阶段建议 | 主要边界 |
| --- | --- | --- | --- |
| 本地执行链 | 保留现有 [固定评估](../evals/README.md) | 继续作为运行时回归门槛 | Fake Provider 与合成任务验证执行链；不代表真实模型的标准集能力 |
| 仓库 issue：兼容层 | SWE-bench Verified | 必接；先用小开发样本校准补丁导出和独立打分 | 500 题、Python；公开时间长且存在测试质量与污染问题，不能单独作为真实开发能力结论 |
| 仓库 issue：语言层 | SWE-bench Multilingual，优先 Rust，再选其他语言 | 必接；Rust 单列，其他语言按语言/仓库报告 | 300 题、9 种语言；Rust 43 题，不能因 agent 用 Rust 实现就假定擅长 Rust 项目 |
| 仓库 issue：时间层 | SWE-bench-Live 的 Python `full` 与 MultiLang `rust` | 接入稳定后纳入首阶段报告；按实际问题日期冻结切片 | 数据集更新时间不等于问题产生时间；公开新题也不能保证模型没有见过 |
| 跨文件重构诊断 | Microsoft RefactorBench | 小样本、有条件接入；逐题检查 AST 测试并补充独立行为检查 | 真实仓库上的手工任务；静态结构通过不等于行为保持，且仓库已归档 |
| 通用终端诊断 | Terminal-Bench **2.1**，Harbor | 另表报告；先选与编程/构建相关且能力边界匹配的任务 | 89 题包含科学计算、系统操作等；子集不是完整 Terminal-Bench 分数 |
| 后续挑战层 | SWE-bench Pro **V2** | 优先于旧版 Pro；独立打分和命令执行桥稳定后试接 | 642 题、4 种语言；更长任务，无 Rust；不得把 V1 的 731 题成绩和 V2 混用 |
| 后续真实重构 | SWE-Refactor；SWE Refactor Bench | 前者用于 Java 行为保持重构；后者用于整仓迁移长任务 | 两者是不同项目；资源、输入粒度和打分器差异很大 |

这是一套工程选型建议，不是上游排行榜的推荐顺序。考虑的是吉光当前以 Git 工作区、文件修改和登记验收为中心的接口，以及先建立可审计打分链的成本。[吉光 CLI 说明](../README.md)、[现有评估说明](../evals/README.md)。

### 1.1 建议的样本与推进门槛

以下是**待实施的本地采样计划**，尚未选定 instance ID，也不是官方 split。先按仓库和语言分层，再用固定 seed 或 `sha256(seed + instance_id)` 排序抽样；公开算法与完整 ID 清单，开发集和保留集不重叠。不要按模型是否答对、gold patch 长短或已知解法挑题。

| 层 | 接入开发样本 | 后续冻结报告样本 | 报告方式 |
| --- | ---: | ---: | --- |
| Verified | 12 | 50 | 固定子集 `% resolved`，明确分母不是 500 |
| Multilingual | Rust 8 | Rust 24 + 其余 8 种语言合计 18 | Rust、其他语言、仓库分别列出；18 题不能支持每种语言的稳定排名 |
| Live | 8 | Python `full` 15 + MultiLang `rust` 15 | 冻结时间窗及实际日期分布，两个来源分开报告 |
| RefactorBench | 4 | 20 | 官方结构通过率与额外行为通过率分别报告 |
| Terminal-Bench 2.1 | 4 | 10 | 编程相关诊断子集的 reward 与失败类型 |

开发样本共 36 题；后续报告共 **142 个仓库任务 + 10 个终端任务**。若预算不足，先只接 Verified 与 Multilingual 的 20 道开发题，其余按表中顺序增加。Pro V2 不计入上述题量，可先在独立开发样本中校准，不能用 HARD-51 代替代表性随机样本。

进入冻结报告前，应由评估方完成环境基线检查、补丁完整性检查、数据隔离检查与预算审阅。公开保留集只是“对本轮调参不可见”，不是真正未知于模型的盲测。最终对照的配置、运行顺序和结论由独立对照方案定义；本文只约束接入与打分所需证据。

## 2. 三类任务必须区分

| 类别 | 输入与交付物 | 能观察到的能力 | 不宜据此声称 |
| --- | --- | --- | --- |
| 仓库级任务 | 特定版本的完整仓库 + issue/重构要求；交付 patch 或源码树 | 搜索、跨文件定位、接口与依赖理解、编译测试、回归保持 | 已证明长期维护性、所有业务行为正确、完整软件生命周期自治 |
| 通用终端任务 | 容器与目标；交付文件、服务状态、构建产物或系统状态 | Shell、调试、工具组合、环境操作；其中部分是 coding | 所有题均为仓库 issue，或终端总分等同于软件开发质量 |
| 单函数/短程序题 | 函数签名、描述和测试；交付局部程序 | 局部代码生成、算法与边界处理 | 已证明会导航真实仓库、维护跨文件兼容、处理依赖环境 |

[HumanEval](https://github.com/openai/human-eval) 是最后一类的典型，可做模型或协议冒烟，但不替代前两类。SWE-Refactor 则是**以目标方法为中心、带仓库与构建上下文**的真实重构任务，既不能当作 HumanEval，也不能当作完全开放的 issue 定位任务。[SWE-Refactor 论文 §3](https://arxiv.org/html/2602.03712v1)。

## 3. 仓库 issue 评测集核对

### 3.1 SWE-bench Verified

**任务与版本。** 数据卡确认 `test` 为 500 道人工筛选的 Python Issue–PR 对，任务是给定修复前仓库和问题描述，生成补丁。它不是新一版综合软件开发基准。[冻结数据卡](https://huggingface.co/datasets/SWE-bench/SWE-bench_Verified/blob/78f471bf655a3137b2e8a75af1501690ec009ec3/README.md)。查询时 SWE-bench 主仓库源码版本为 **5.0.2**，可见的最新版本 tag 为 `v5.0.1`；下文使用明确 commit，不把源码版本号等同于已验证的 PyPI 发布版本。[源码版本](https://github.com/SWE-bench/SWE-bench/blob/02e7a74ffd0b707aab73d203fe87bdc7c76afc8e/swebench/__init__.py)、[tags](https://github.com/SWE-bench/SWE-bench/tags)。

**固定环境。** 至少固定数据集 revision、`instance_id`、`repo`、`base_commit`、`environment_setup_commit`（存在时）、评测代码与任务定义 commit、镜像 digest、架构及资源。`base_commit` 固定代码，不能独自固定依赖解析与镜像内容。当前 v5 使用单独的 `swe-bench-tasks` 构建环境；只锁 Python 包还不够。[v5 README](https://github.com/SWE-bench/SWE-bench/blob/02e7a74ffd0b707aab73d203fe87bdc7c76afc8e/README.md)。

**测试与独立打分。** 评估方在新容器中应用候选补丁与受控 `test_patch`，检查对应的 FAIL_TO_PASS 和 PASS_TO_PASS。这里通常是基准选择的相关测试，不意味着跑完上游全部测试。使用官方解析器及 resolved 判定，不能把吉光的完成状态、某条命令 exit 0 或与 gold patch 的文本相似度当作解题成功。候选预测格式为 JSONL 的 `instance_id`、`model_name_or_path`、`model_patch`。[官方评估文档](https://www.swebench.com/SWE-bench/guides/evaluation/)、[评分实现](https://github.com/SWE-bench/SWE-bench/blob/02e7a74ffd0b707aab73d203fe87bdc7c76afc8e/swebench/harness/grading.py)。

**安装与资源。** 源码 `pyproject.toml` 要求 Python ≥3.10，优先于仍写 3.9+ 的安装网页；建议统一使用隔离的 Python 3.12 环境。需要 Git、Docker，ARM 本地构建还涉及 Buildx。官方建议 x86_64、至少 8 CPU、16 GB RAM、120 GB 空闲磁盘，ARM 支持仍标为实验性；这些是上游建议，尚未测量吉光环境。[包定义](https://github.com/SWE-bench/SWE-bench/blob/02e7a74ffd0b707aab73d203fe87bdc7c76afc8e/pyproject.toml)、[资源说明](https://github.com/SWE-bench/SWE-bench/blob/02e7a74ffd0b707aab73d203fe87bdc7c76afc8e/README.md#-usage)。

**适用限制。** OpenAI 在 2026-02-23 报告污染和测试缺陷，并停止把它作为前沿能力进展指标。其中“59.4% 有问题”来自特意审计的 138 道经常失败题，**不是全体 500 题的无偏缺陷率**。因此保留它的生态兼容与回归价值，同时把问题级失败证据和其他层一起看。[官方审计](https://openai.com/index/why-we-no-longer-evaluate-swe-bench-verified/)。

### 3.2 SWE-bench Multilingual

**规模与语言。** 冻结数据卡为 300 题：Ruby 44、Rust 43、PHP 43、Java 43、Go 42、C 30、JavaScript 26、TypeScript 17、C++ 12。包含真实仓库的 issue 修复/变更，沿用补丁和测试执行评估；语言指源码语言，任务文字主要为英语。[冻结数据卡](https://huggingface.co/datasets/SWE-bench/SWE-bench_Multilingual/blob/846e647b9f33c0b51b739d005d13d85493c9af09/README.md)。

**来源差异要保留。** 数据卡写 41 个仓库，官网与 FAQ 写 42 个。本文不擅自调和；生成 manifest 时对所锁 revision 的 `repo` 去重，以实际记录为分母，并保留官网口径。Rust 的 43 题来自 7 个仓库，不能当作 43 个独立项目。[官网介绍](https://www.swebench.com/multilingual.html)、[FAQ](https://www.swebench.com/SWE-bench/faq/)。

**环境与打分。** 与 Verified 共用官方 SWE-bench 接口，但每题应使用其自身的 `image`、`eval_script`、`log_parser` 与测试集合；不能把 Python 的安装/测试命令套到所有语言。冻结修复前 commit、镜像 digest、Rust/C/C++/JDK/Node 等工具链，优先使用发布环境。只向吉光提供题目和修复前工作树，评测字段留在评分侧。[任务字段及样例](https://huggingface.co/datasets/SWE-bench/SWE-bench_Multilingual)。

**第一阶段价值。** Rust 子集能直接暴露 crate 特性、公共 API、并发/异步及跨模块修改中的执行问题。上述是候选能力覆盖方向，不能在尚未检查每题前宣称全部题型均已覆盖。按仓库报告可减少某个项目主导总分的误读；其他语言用于检验工具链是否依赖 Rust 特定假设。

### 3.3 SWE-bench-Live：较新问题与多语言层

**使用当前 Microsoft 主仓库。** 当前入口是 `microsoft/SWE-bench-Live`，不是仍保留旧接口的 `SWE-bench-Live/SWE-bench-Live` GitHub fork；后者与 Hugging Face 同名数据集也不是同一对象。当前仓库涵盖 Python、多语言和 Windows，Python-only 老实现另在分支保存。[当前 README](https://github.com/microsoft/SWE-bench-Live/blob/f04ca5c17493fea076b3ae0eee7d21916c074bda/README.md)、[旧 fork](https://github.com/SWE-bench-Live/SWE-bench-Live)。

| 冻结数据集 | split 与题量 | 用途 |
| --- | --- | --- |
| `SWE-bench-Live/SWE-bench-Live` | `test` 1000、`lite` 300、`verified` 500、`full` 1888；各 split 可能重叠 | 首阶段从 `full` 按真实日期切片；此处的 `verified` 不是原版 SWE-bench Verified |
| `SWE-bench-Live/MultiLang` | c 111、cpp 142、go 138、js 108、rust 171、java 160、ts 111、cs 136，共 1077 | 首阶段选 `rust`；其余后续扩展 |

题量取查询时锁定 revision 的官方数据卡/API；不是把所有 split 相加后的唯一题数。[Python 数据卡](https://huggingface.co/datasets/SWE-bench-Live/SWE-bench-Live/blob/babb27e45e072219195db7a744bbf0d3c1a36e56/README.md)、[多语言数据卡](https://huggingface.co/datasets/SWE-bench-Live/MultiLang/blob/b0c7fbf2a4b5c67823518c9a249cbdc4d61d67f2/README.md)。

**协议。** 官方只允许 rollout 读取 `problem_statement` 和题目镜像；禁止把 `hints`、gold patch、测试补丁、FAIL_TO_PASS 等交给 agent，禁止运行后用隐藏评测结果继续修改，也禁止读取未来提交/PR。必须是单次 rollout；吉光内部预先规定的续 Run 可以作为一次尝试的一部分，但总预算固定，不能在拿到隐藏分数后恢复。[正式协议](https://github.com/microsoft/SWE-bench-Live/blob/f04ca5c17493fea076b3ae0eee7d21916c074bda/evaluation/README.md#agent-rollout-on-swe-bench-live)。

**安装、环境与打分。** 当前主仓库要求 Python 3.12、Git、Docker，递归取得含 `launch/` 的依赖并安装；用 `python -m evaluation.evaluation`，不是旧 fork 的 `swebench.harness`。预测是以 instance ID 为键、内含 `model_patch` 的 JSON。应尊重数据记录的 `docker_image` 和 `rebuild_cmds`；部分 Python 环境已经纠正为不可变 digest，回退到默认镜像会遗漏修正。[安装入口](https://github.com/microsoft/SWE-bench-Live/blob/f04ca5c17493fea076b3ae0eee7d21916c074bda/README.md#-set-up)、[评估说明](https://github.com/microsoft/SWE-bench-Live/blob/f04ca5c17493fea076b3ae0eee7d21916c074bda/evaluation/README.md)、[环境修正字段](https://huggingface.co/datasets/SWE-bench-Live/SWE-bench-Live/blob/babb27e45e072219195db7a744bbf0d3c1a36e56/README.md)。

**资源与有效性。** 官方估计每实例 4 CPU、16 GB RAM，某些大型 C++ 仓库需要约 50 GB RAM；建议在本机把 gold patch 跑三次排除失效环境，并记录实际有效题数。这是将来由评估方进行的预检，不是本文已执行的结果。冻结名单前做预检，对所有候选配置使用同一名单，同时报告原始题数、排除原因与有效分母。[资源与 gold 预检](https://github.com/microsoft/SWE-bench-Live/blob/f04ca5c17493fea076b3ae0eee7d21916c074bda/evaluation/README.md#run-gold-patch)。

**新鲜度界限。** 官方保留 `lite`/`verified` 稳定，把更新放入 `full`；不要看到仓库 2026 年更新就声称题目来自 2026 年。采样时验证 `created_at` 的定义和范围，保存最早/最晚日期。若模型可核实的训练截止时间早于候选题，可做时间隔离；若无可信截止时间，仍标记为“公开时间切片”，不称“无污染盲测”。

### 3.4 SWE-bench Pro V2：挑战层

**当前发布。** V2 于 2026-09-22 发布，642 题、11 仓库：Go 256、Python 237、JavaScript 145、TypeScript 4。HF `default/test` 已指向 V2，`hard/test` 为 HARD-51，`v1/test` 保留旧 731 题。任务来自真实 PR，包含缺陷、功能及其他长跨度变更；输入包括 `problem_statement`、`requirements`、`interface`，与 Live 的只读一个字段协议不同。[V2 数据卡](https://huggingface.co/datasets/ScaleAI/SWE-bench_Pro/blob/2d52cb3df914a3fcf80c7f66738b3a88ae37fc50/README.md)、[发布公告](https://labs.scale.com/leaderboard/swe_bench_pro_public_v2)。

**打分与环境。** 官方发布的是 Harbor 任务目录、清理 Git 历史的 linux/amd64 镜像、verifier、参考解和逐文件 SHA256SUMS。锁定协议要求 agent 侧除模型端点外离线、50 分钟总任务预算，导出 `model.patch` 后由 `PatchReplayAgent` 在新镜像中重放，**以重新打分结果为准**。不要沿用 V1 的 Docker Hub 镜像列和 `swe_bench_pro_eval.py` 作为 V2 接口。[锁定协议](https://github.com/scaleapi/SWE-bench_Pro-os/blob/66f92766bba642462d4bbe5479e83f91f9211862/v2/README.md)。

**质量证据的时序。** 2026-07-08 的 OpenAI 审计估计当时 Pro 约 30% 题目有问题，并撤回了此前推荐；这是 V2 发布前的审计。V2 随后宣称删除 89 题并修复说明、测试和环境，发布 gate 自报 gold 全过、空补丁全失败。两者都应列出：不能把旧审计比例直接套到 V2，也不能把作者 gate 当作我们已独立验证或已经消除污染的证明。[前期审计](https://openai.com/index/separating-signal-from-noise-coding-evaluations/)、[V2 release gate](https://github.com/scaleapi/SWE-bench_Pro-os/blob/66f92766bba642462d4bbe5479e83f91f9211862/v2/GATE.md)。

**成本与接入边界。** 官方示例使用 Harbor ≥0.22 和 Modal；选择本地 Docker 必须另验证其网络隔离等价性，不能仅去掉 `-e modal` 就宣称遵守锁定协议。本项目可候选锁 Harbor 0.28.0，其 Modal extra 实际要求 ≥1.6.0，高于 Pro 文档当时写的最低 1.5.1。资源按各题 `task.toml` 申请，任务超时 3000 秒不包含全部拉镜像和评分成本。首阶段不把更难的 HARD-51 当作总体能力样本。[Pro 接入说明](https://github.com/scaleapi/SWE-bench_Pro-os/blob/66f92766bba642462d4bbe5479e83f91f9211862/v2/README.md)、[Harbor 0.28.0 包定义](https://github.com/harbor-framework/harbor/blob/5e117052dfa4a6262c93fc5d5655473b0ce38969/pyproject.toml)。

## 4. 终端与真实重构候选核对

### 4.1 Terminal-Bench：新接入选 2.1

**版本。** 2.0 有 89 个任务，官方后续发布 **2.1** 修复任务漂移、资源预算及说明与测试不一致等问题。发布文章写修改 28 题，当前仓库 README 写 26 题；这里保留差异，以冻结的任务 manifest 为准。不能把 `terminal-bench@2.0`、2.1、第三方“Verified”修订版当作同一版本。[2.1 公告](https://www.tbench.ai/news/terminal-bench-2-1)、[2.1 README](https://github.com/harbor-framework/terminal-bench-2-1/blob/12b7565679ce5006230b820666353673a133db93/README.md)。

**任务与语言。** 这是 Linux 容器中的通用终端工作，包含编译调试、漏洞修复、数据处理、科学计算、系统和工具安装等，语言/工具随题目变化。不是一个只有 Rust/Python/JS issue 的仓库集合。编程相关题也不都能在单个 Git 仓库目录内完成；系统路径、服务、GPU、外部资源均可能成为必要条件。[任务定位](https://github.com/harbor-framework/terminal-bench-2/blob/2fd12b88aafdd04a52c298e3940bcb189f9766d6/README.md)、[2.1 任务清单](https://github.com/harbor-framework/terminal-bench-2-1/blob/12b7565679ce5006230b820666353673a133db93/tasks/dataset.toml)。

**环境与评分。** Harbor 任务由 instruction、`task.toml`、environment、solution 和 tests 等组成。agent 只获得任务说明与运行环境，verifier 在 agent 结束后运行，写 `/logs/verifier/reward.txt` 或 `reward.json`。某些任务使用共享环境验证，另一些使用单独验证环境；默认行为和字段随 Harbor 版本演化，不能以“用了 Harbor”就证明 agent 无法影响评分。接入时核对锁定任务的实际执行路径。[任务格式](https://docs.harborframework.com/tasks/overview)、[verifier 约定](https://docs.harborframework.com/tasks/verifier)。

**安装与资源。** 候选固定 Harbor 0.28.0，要求 Python ≥3.12；本地需 Docker，云沙箱是可选依赖和额外费用。CPU、内存、磁盘、GPU及 agent/verifier 超时以每个 `task.toml` 为准，没有覆盖全部任务的统一小规格最低值。首轮并发 1–2 是本项目的保守建议；不得把个别任务配置或“4 并发 8 GB”教程当作全套保证。[包定义](https://github.com/harbor-framework/harbor/blob/5e117052dfa4a6262c93fc5d5655473b0ce38969/pyproject.toml)、[任务配置](https://docs.harborframework.com/tasks/configuration)。

**冻结与可比性。** 2.1 当前 Git manifest 引用具体 task digest；Hub 可见 revision 6 的包版本字段是 `2.0.2`，这是 Hub 包版本，与 benchmark 名称“2.1”不同。存完整 manifest、任务内容 digest 与镜像 digest，不能只记 `latest`。2.0 的 Harbor 内置 registry 则固定到较早 commit `69671fbaac6d67a7ef0dfec016cc38a64ef7a77c`，并非当前 2.0 GitHub HEAD。[2.1 manifest](https://github.com/harbor-framework/terminal-bench-2-1/blob/12b7565679ce5006230b820666353673a133db93/tasks/dataset.toml)、[Hub revision 6](https://hub.harborframework.com/orgs/terminal-bench/datasets/terminal-bench-2-1/6/versions)、[Harbor 固定 registry](https://github.com/harbor-framework/harbor/blob/5e117052dfa4a6262c93fc5d5655473b0ce38969/registry.json)。

**第一阶段边界。** 吉光需要 Git 工作区、登记命令与受限文件路径；任意终端、多个路径和系统操作未必等价。先审核并公开可支持的子集及不支持原因。原题可以使用的能力若被禁用，应记录为能力边界，不能在看完结果后删除失败题。将来全套运行还需执行官方协议；当前 2.1 README 写明至少每题 5 次尝试并公开轨迹，且社区排行榜提交暂关、仅维护者运行接纳。本文不安排任何上传或提交。[排行榜政策](https://github.com/harbor-framework/terminal-bench-2-1/blob/12b7565679ce5006230b820666353673a133db93/README.md#submitting-to-the-leaderboard)。

### 4.2 Microsoft RefactorBench：低成本跨文件结构诊断

**性质。** 100 道手工构造的跨文件任务，每题有 base、descriptive、lazy 三种说明，覆盖 9 个 Python 仓库。真实的是仓库上下文，任务不等同于从上游历史 PR 采样的纯重构。包括重命名、移动、拆分、接口变更等，可诊断引用追踪与指令遵循；指定一种说明粒度，不能把同题三种提示当三道独立样本。[论文](https://arxiv.org/abs/2503.07832)、[任务映射](https://github.com/microsoft/RefactorBench/blob/210b2d15a373ad265aa721f70199c9962d7de069/scripts/base_mapping.py)。

**固定与评分。** 仓库内附任务生成时的完整项目副本；应直接锁这些目录的内容哈希和 benchmark commit，不替换为对应项目的最新分支。官方建议 Docker 化。外部 Python `unittest`/AST 检查验证移动、名称、导入等结构，评分器需要保持预期的相对路径布局；额外的上游运行测试可验证行为，但应作为附加指标，不能悄悄改成新的“官方分数”。[官方仓库说明](https://github.com/microsoft/RefactorBench/blob/210b2d15a373ad265aa721f70199c9962d7de069/README.md)、[示例 AST 测试](https://github.com/microsoft/RefactorBench/blob/210b2d15a373ad265aa721f70199c9962d7de069/tests/fastapi_refactor/get-auth-scheme-param-test.py)。

**已发现的静态接入风险。** 上述 FastAPI 示例测试在同一类中两次定义 `test_import_get_auth_scheme_param`，分别检查 oauth2 与 http 文件。按 Python 类定义规则，后者覆盖前者。这是静态走读所得，未运行测试；它足以说明不能直接宣称 100 题都有完备判据。接入前枚举实际收集的测试，审核此类漏检，并固定原版分数与修正分数的不同标识。

**安装与维护。** 官方仓库没有统一的已锁依赖/镜像资源契约；AST 检查本身与各项目完整测试的依赖成本差别大。需按项目冻结 Python、依赖、工作目录与 Dockerfile。仓库于 2026-09-15 归档，无新维护承诺。[仓库状态](https://github.com/microsoft/RefactorBench)。因此作为条件诊断层，先不承担唯一的真实重构质量门槛。

### 4.3 SWE-Refactor：Java 历史上的行为保持重构

**性质与版本。** 论文为 18 个 Java 项目的 1099 个开发者真实重构，922 个原子、177 个复合任务；输入包含目标方法、重构类型和仓库结构。构建、测试和 AST 重构检测共同评价，CodeBLEU 是相似性辅助量，不能代替行为与结构正确性。[论文 v1](https://arxiv.org/html/2602.03712v1)。

查询发现旧 Zenodo v2 记录已不是最新：当前 latest 跳转到 **记录 23194601，发布日期 2026-10-06**，仍描述 1099 题，归档文件约 233 MB。只核对了记录和元数据，未下载、解包或验证脚本是否开箱可用。记录的作者字段仍为 anonymous；正式接入还须逐项确认归档与论文版本、任务 ID 和评分脚本的对应关系。[当前归档记录](https://zenodo.org/records/23194601)、[机器可读元数据](https://zenodo.org/api/records/23194601)、[旧 v2 记录](https://zenodo.org/records/17655592)。

**固定与安装。** 逐题保存原始/目标 commit 的方向、实际 parent/base、`compileJDK`、`compileCommand`、方法与路径标识、覆盖信息和检测器版本；`commitId` 可能指重构后的提交，必须验证后再创建修复前工作树，不能直接假定它就是 base。归档说明要求 Python requirements、Java 8/11/17/21、Maven/Gradle、jenv；原始 RAG 流程还使用 ChromaDB 与 API 配置。吉光适配应只复用独立编译/测试和结构检测，不必照搬作者的 RAG 或多 agent 生成流程。[归档安装与 schema](https://zenodo.org/records/23194601)。

**边界。** 比 RefactorBench 更贴近真实纯重构历史，但 Java 与已指定方法的任务不是吉光的首要 Rust issue 入口；环境复刻和结构判据成本也更高。公开包同时含重构后代码、diff 与既有模型解答，必须从运行容器中隔离。第一阶段仅列后续真实重构候选，不声称已经接入。

### 4.4 SWE Refactor Bench：整仓技术栈迁移

**这是另一个项目。** Einsia 的 20 个任务从冻结开源发行版迁移到新语言、框架、平台或构建系统，例如 C→Rust、actix-web→axum、Maven→Gradle；保留公开接口、产物和可观察行为。不是前述 Java 的 SWE-Refactor。[官方定义与任务表](https://github.com/Einsia/SWE-Refactor-Bench/blob/0d5d7310e64970826ffbe53fb53a349114acd69c/README.md)。

**固定与打分。** `environment/original.tar.gz` 与 `original.sha256` 固定 State A，单独镜像隔离评分。三阶段依次检查是否完成迁移、行为测试全部通过、六个独立验证模型寻找可复现反例。分数为 `I[迁移通过] × I[行为全过] × (40 + 10 × 未找到反例的验证器数)`；执行审计也用模型，不能当成全确定性测试集。保持原仓库不改会通过部分行为检查，却应无法通过迁移 gate。[任务 schema 与判分](https://github.com/Einsia/SWE-Refactor-Bench/blob/0d5d7310e64970826ffbe53fb53a349114acd69c/docs/SCHEMA.md)。

**成本与适用性。** 作者将任务定为数小时至数十小时，验证层还可能增加六个各一小时的模型尝试及审计费用，需要固定 grader 模型、prompt、预算、投票与重放结果。虽然含 Rust，仍超过第一阶段运行时校准范围。若未来用吉光替换发布时固定的 Codex/Claude Code harness，应标注为 agent 替换实验，并保留相同环境和评分标准，不能宣称复现原配置。[运行入口](https://github.com/Einsia/SWE-Refactor-Bench/blob/0d5d7310e64970826ffbe53fb53a349114acd69c/README.md#running-it)、[harness 与预算契约](https://github.com/Einsia/SWE-Refactor-Bench/blob/0d5d7310e64970826ffbe53fb53a349114acd69c/docs/SCHEMA.md)。

## 5. 可冻结的版本登记

以下标识从官方 GitHub/Hugging Face/Zenodo 元数据在查询日读取，**没有执行 checkout、镜像拉取或可运行性验证**。`main`、`latest` 和别名仅用于查找，不作为复现实验标识。正式 manifest 还要补所选每题的 base commit、image digest、脚本哈希与本地依赖锁。

| 对象 | 查询到的可冻结标识 | 直接来源 |
| --- | --- | --- |
| SWE-bench harness，源码版本 5.0.2 | `02e7a74ffd0b707aab73d203fe87bdc7c76afc8e` | [commit](https://github.com/SWE-bench/SWE-bench/commit/02e7a74ffd0b707aab73d203fe87bdc7c76afc8e) |
| SWE-bench v5 任务定义 | `3d07b464b7b311a0cbfb5ed5b2d8a3b96f84a33d` | [task repo](https://github.com/SWE-bench/swe-bench-tasks/tree/3d07b464b7b311a0cbfb5ed5b2d8a3b96f84a33d) |
| Verified，`default/test` | HF revision `78f471bf655a3137b2e8a75af1501690ec009ec3` | [dataset tree](https://huggingface.co/datasets/SWE-bench/SWE-bench_Verified/tree/78f471bf655a3137b2e8a75af1501690ec009ec3) |
| Multilingual，`default/test` | HF revision `846e647b9f33c0b51b739d005d13d85493c9af09` | [dataset tree](https://huggingface.co/datasets/SWE-bench/SWE-bench_Multilingual/tree/846e647b9f33c0b51b739d005d13d85493c9af09) |
| SWE-bench-Live harness | `f04ca5c17493fea076b3ae0eee7d21916c074bda` | [commit](https://github.com/microsoft/SWE-bench-Live/commit/f04ca5c17493fea076b3ae0eee7d21916c074bda) |
| Live Python，`default/full` 等 | HF revision `babb27e45e072219195db7a744bbf0d3c1a36e56` | [dataset tree](https://huggingface.co/datasets/SWE-bench-Live/SWE-bench-Live/tree/babb27e45e072219195db7a744bbf0d3c1a36e56) |
| Live MultiLang，`default/rust` 等 | HF revision `b0c7fbf2a4b5c67823518c9a249cbdc4d61d67f2` | [dataset tree](https://huggingface.co/datasets/SWE-bench-Live/MultiLang/tree/b0c7fbf2a4b5c67823518c9a249cbdc4d61d67f2) |
| Pro V2 harness/任务定义 | tag `v2.0.0` → `66f92766bba642462d4bbe5479e83f91f9211862`；保留 `v2/SHA256SUMS` | [release tree](https://github.com/scaleapi/SWE-bench_Pro-os/tree/66f92766bba642462d4bbe5479e83f91f9211862/v2) |
| Pro 数据 | HF revision `2d52cb3df914a3fcf80c7f66738b3a88ae37fc50`；明确 `default`/`hard`/`v1` 与 `test` | [dataset tree](https://huggingface.co/datasets/ScaleAI/SWE-bench_Pro/tree/2d52cb3df914a3fcf80c7f66738b3a88ae37fc50) |
| Harbor 候选运行器 | tag `v0.28.0` → `5e117052dfa4a6262c93fc5d5655473b0ce38969` | [release tree](https://github.com/harbor-framework/harbor/tree/5e117052dfa4a6262c93fc5d5655473b0ce38969) |
| Terminal-Bench 2.1 任务 manifest | Git `12b7565679ce5006230b820666353673a133db93`；`tasks/dataset.toml` SHA-256 `d90b4389992d07ed6f4ab8de963a70241eaa4b60072eeaec4c3b261b6c4a6dd8` | [manifest](https://github.com/harbor-framework/terminal-bench-2-1/blob/12b7565679ce5006230b820666353673a133db93/tasks/dataset.toml) |
| Terminal-Bench 2.1 Hub 包 | 查询可见 revision **6**，包版本 **2.0.2**；逐 task digest 见 manifest | [version history](https://hub.harborframework.com/orgs/terminal-bench/datasets/terminal-bench-2-1/6/versions) |
| Terminal-Bench 2.0 兼容对象 | 内置 registry 的 task commit `69671fbaac6d67a7ef0dfec016cc38a64ef7a77c`；查询 Git HEAD 为 `2fd12b88aafdd04a52c298e3940bcb189f9766d6`，两者不同 | [registry](https://github.com/harbor-framework/harbor/blob/5e117052dfa4a6262c93fc5d5655473b0ce38969/registry.json)、[2.0 repo](https://github.com/harbor-framework/terminal-bench-2/tree/2fd12b88aafdd04a52c298e3940bcb189f9766d6) |
| RefactorBench | `210b2d15a373ad265aa721f70199c9962d7de069`，归档状态 | [commit](https://github.com/microsoft/RefactorBench/commit/210b2d15a373ad265aa721f70199c9962d7de069) |
| SWE-Refactor 论文/数据 | arXiv `2602.03712v1`；数据 DOI `10.5281/zenodo.23194601`；ZIP MD5 `1490e8c840c52a26355d701831f32baf`，233357896 bytes | [paper](https://arxiv.org/abs/2602.03712v1)、[record metadata](https://zenodo.org/api/records/23194601) |
| SWE Refactor Bench | `0d5d7310e64970826ffbe53fb53a349114acd69c`；论文 `2608.23564` | [commit](https://github.com/Einsia/SWE-Refactor-Bench/commit/0d5d7310e64970826ffbe53fb53a349114acd69c)、[paper](https://arxiv.org/abs/2608.23564) |

ZIP 的 MD5 是 Zenodo 发布的传输核对值，不替代正式接入下载后计算 SHA-256。Hub 的短 content hash 未作为完整哈希抄入；按已固定 Git manifest 中的完整 task digest 解析内容，仍需核对两种分发路径是否完全一致。表中不同版本不默认互相兼容。

## 6. 许可证与公开解答

| 对象 | 核对结论 | 接入时保留的边界 |
| --- | --- | --- |
| SWE-bench 代码 | [MIT](https://github.com/SWE-bench/SWE-bench/blob/02e7a74ffd0b707aab73d203fe87bdc7c76afc8e/LICENSE) | 代码许可证不能自动替代每个上游项目、issue、补丁及镜像依赖的条款 |
| Verified / Multilingual / task repo | Multilingual 卡标 MIT；查询 Verified 卡未声明统一 license，task repo API 也未识别统一 license | 不给所有数据统一臆定 MIT；按选中仓库保存 LICENSE/NOTICE 与数据卡。保留发布和再分发前的待核对项 |
| SWE-bench-Live | [harness MIT](https://github.com/microsoft/SWE-bench-Live/blob/f04ca5c17493fea076b3ae0eee7d21916c074bda/LICENSE)，HF 两个数据卡标 MIT | 另保留题目所依赖仓库与容器内容许可证 |
| Pro V2 | [harness MIT](https://github.com/scaleapi/SWE-bench_Pro-os/blob/66f92766bba642462d4bbe5479e83f91f9211862/LICENSE)；数据卡明确任务内容仍遵从 11 个上游仓库各自条款 | 含 copyleft 仓库；“使用 copyleft 以降低污染”是构建策略，不能推导为法律上或事实上不可能进入训练集 |
| Harbor / Terminal-Bench 2.1 | [Harbor Apache-2.0](https://github.com/harbor-framework/harbor/blob/5e117052dfa4a6262c93fc5d5655473b0ce38969/LICENSE)、[TB2.1 Apache-2.0](https://github.com/harbor-framework/terminal-bench-2-1/blob/12b7565679ce5006230b820666353673a133db93/LICENSE) | 具体任务随附的上游程序、数据、模型权重仍可能有其他条款 |
| RefactorBench | [LICENSE 是多来源许可汇编](https://github.com/microsoft/RefactorBench/blob/210b2d15a373ad265aa721f70199c9962d7de069/LICENSE)，不是统一 MIT | Django/Flask 等 BSD，Salt/Requests/Tornado 等 Apache-2.0，FastAPI MIT，Ansible GPLv3；不要忽略复制进仓库的代码条款 |
| SWE-Refactor | [Zenodo 元数据 CC-BY-4.0](https://zenodo.org/api/records/23194601) | 不等于所有 Java 项目、检测器、第三方包都变成 CC-BY；论文许可也不能替代 artifact 许可 |
| SWE Refactor Bench | [自有代码与任务 Apache-2.0；NOTICE 列上游发行版](https://github.com/Einsia/SWE-Refactor-Bench/blob/0d5d7310e64970826ffbe53fb53a349114acd69c/README.md#licensing) | 保留原始归档各自许可及 NOTICE |

以上是来源标注与接入清单，不是对再分发场景的法律结论。本轮不复制任何 benchmark 代码、参考解或数据进吉光产品代码。

公开基准的参考 patch、测试和轨迹可以用于评估器预检，**不能进入被测 agent 的输入、可搜索目录或网络路径**。Verified、Multilingual、Live、Pro 均存在公开上游修复；Terminal-Bench 有 oracle solutions；RefactorBench 的公开结构断言也会泄露目标；SWE-Refactor 归档含 after-code、diff 与模型输出；整仓迁移项目公开评分内容和既有轨迹。隐藏本轮评测文件只防运行时泄露，不能撤销预训练污染。

## 7. 可审阅的接入步骤

下面全部是未来实施步骤。现阶段不创建脚本、不安装环境、不执行其中命令。

### 7.1 固定输入、环境和评分器

1. **评估控制面独立于 agent 工作区。** 在吉光仓库之外准备 benchmark checkout、只读数据快照、镜像缓存和评分器；每题新容器/工作区，每次尝试独立 data-dir。不要把主仓库、用户 `$HOME`、其他题的结果或 Docker socket 挂进 agent 容器。
2. **锁上游和吉光产物。** 使用第 5 节 commit/revision；记录吉光二进制 SHA-256、构建输入、Cargo.lock、工具链、profile、模型精确 ID/可用快照、思考模式、协议和模型端点策略。主会话可能继续改运行时，正式实验必须另外冻结候选，不能以本文调研时的工作树冒充实验版本。
3. **生成评估 manifest。** 先固定合法题库、开发/保留分割与抽样算法，再保存每题的完整环境契约。构建时联网预取依赖，运行时只允许预先规定的网络；镜像使用 `repo@sha256:…`，依赖锁和脚本也计算哈希。记录 OS/CPU 架构、容器运行器、CPU/RAM/磁盘/超时和缓存策略。
4. **评估方做有效性预检。** 对 issue 修复题检查修复前的目标失败、gold 的成功和回归保持；Live 按官方建议 gold 三次。对重构/迁移题，修复前行为测试本应通过，空修改必须在结构/迁移判据上失败，不能套用 issue 的“空补丁行为失败”假设。预检结果不交给 agent，也不算吉光得分。
5. **预先登记排除规则。** 镜像缺失、确定的 oracle 失败、资源规格不满足、依赖失效或说明矛盾可以标为环境/题目问题；保存原始日志。所有候选使用同样名单，冻结后新发现问题保留原始分母与修订版报告，不能只删某个配置的失败题。

建议 manifest 的字段契约如下；尖括号都是待填内容，哈希不使用示例伪值：

```yaml
benchmark: <name-and-version>
dataset_id: <official-id>
dataset_revision: <full-commit>
config: <config>
split: <split>
instance_id: <official-id>
repo: <upstream-url>
base_commit: <full-commit>
environment_setup_commit: <commit-or-not-applicable>
task_content_digest: <sha256>
image_digest: <repository@sha256:digest>
platform: linux/amd64
resource_limits: <cpu-memory-storage-agent-and-verifier-timeouts>
agent_input_sha256: <sha256>
evaluator_commit: <full-commit>
verifier_sha256: <sha256>
agent_binary_sha256: <sha256>
model_and_profile: <exact-model-protocol-thinking-profile-version>
budget_and_network_policy: <predeclared-policy>
sampling_seed_and_group: <seed-and-dev-or-holdout>
```

字段契约由本文建议，不冒充任何上游统一 schema；Terminal-Bench 没有上游 Git 仓库的题目须显式 `not-applicable`，另存环境/产物契约。

### 7.2 接到吉光 CLI，不把评分器当自我验收

6. **先支持补丁型任务。** 用 benchmark 的基础镜像与指定 `base_commit` 建立 Git 工作区；只传合法的问题文本、已有代码和通用操作规则。依据项目公开命令登记 `--verify`/`--accept`；独立隐藏测试不能登记给 agent。吉光的 `verify` 结果用于推进任务，最后成绩由容器外评分决定。[CLI 的验收/授权/预算](../README.md)。
7. **单独处理命令授权桥。** 当前说明中的 `--allow-command` 是精确 argv 授权，无法直接等价于任意 Shell。先列出实际所需命令与授权策略；如要提供通用容器执行能力，应由独立适配层在受限容器内实现并记录，与默认 profile 分开标识。不能在宿主机上通过宽泛 Shell argv 绕过运行边界。需要交互审批而未执行的任务仍记录其终局，不能伪装成已经运行失败的测试。
8. **输出完整候选。** 停止 agent 后保存 tracked、staged、untracked 文件及删除/重命名的完整差异，排除 agent 状态和凭据。`git diff` 默认不会包含 untracked 文件，不能直接使用它作为“完整 patch”。在独立副本中确认导出 patch 可从准确 base 应用，所得树与交付树一致；记录 patch 与最终树 SHA-256。必要时先在隔离副本中把新增文件纳入 diff，再导出，不能为方便修改被测轨迹。
9. **新容器评分。** 评分器从相同 base/digest 启动，应用候选，在受控流程中加入 test patch，再运行原版 verifier。不继承 agent 改过的依赖缓存、评分文件、环境变量或运行中进程。Pro V2 必须走它的 fresh-sandbox regrade；通用终端题若交付物是数据库/服务状态，应使用原题允许的状态或 artifact 转移流程，不能硬转成 Git patch。
10. **证据与终局分开。** 保存初始题目/树、输入摘要、逐轮模型与工具轨迹、stdout/stderr、argv、终止原因、patch、评分器原始日志、resolved/reward、资源和 API 用量。吉光报告 completed 但独立评分失败，应明确记成不一致；API失败、OOM、镜像失败与解题错误分开分类。

SWE-bench v5 的候选评分命令形状如下。`<frozen-local-dataset>` 是评估方从指定 HF revision 产生的本地冻结文件，避免 CLI 默认追踪远端 HEAD；格式和参数仍须在正式接入时核对锁定版本。

```sh
swebench eval <frozen-local-dataset> \
  -p <candidate-predictions.jsonl> \
  --run-id <unique-agent-config-dataset-patch-id> \
  -j 1 \
  --task-repo <pinned-swe-bench-tasks>
```

这是打分命令，不调用 `swebench infer` 替吉光作答。每次新 patch 使用新 run ID；官方说明评估缓存仅以 run ID 和 instance ID 为键，复用 ID 可能读到旧分数。[v5 用法与缓存](https://github.com/SWE-bench/SWE-bench/blob/02e7a74ffd0b707aab73d203fe87bdc7c76afc8e/README.md#-usage)。

Live 的对应接口为：

```sh
python -m evaluation.evaluation \
  --dataset <frozen-local-dataset.jsonl> \
  --platform linux \
  --patch_dir <candidate-patches.json> \
  --output_dir <unique-grading-output> \
  --workers 1 \
  --overwrite 0
```

它的预测容器是 ID→`model_patch` 的 JSON，不能误用 SWE-bench 的 JSONL。只有评估控制面读取隐藏字段。[Live 格式与命令](https://github.com/microsoft/SWE-bench-Live/blob/f04ca5c17493fea076b3ae0eee7d21916c074bda/evaluation/README.md)。

### 7.3 Harbor 适配与小样本接入验收

11. **增加安装型适配器，而不是替换吉光 harness。** 实现 Harbor `BaseInstalledAgent` 或 `BaseAgent`：安装/挂载固定 Linux 吉光二进制，指定合法 workspace/data-dir，传入原始 instruction，转换终局和用量，导出原生轨迹或 ATIF。这是待开发接口，本文没有已有 `JiguangAgent` 的运行命令或成功结果。[官方 custom-agent 指南](https://docs.harborframework.com/agents/custom-agents)。
12. **物化固定任务内容。** 对 TB2.1 从固定 Git `dataset.toml` 或明确 Hub revision 解析所有 task digest，再保存只读本地内容；不能只克隆 leaderboard/manifest 仓库就假设所有环境已在本地。Pro V2 则是 Git `v2/tasks/` 的自包含目录。各自核对镜像 digest、tests/solution 的可见时机和网络隔离；兼容接口不代表相同语义。
13. **将接入检查与能力成绩分开。** 最小验收是：题目输入不含解答字段；agent 结束后可回读完整差异；空交付/参考交付由评估方给出符合任务类型的结果；新容器可重放；终止/超时也有日志；成本计量不把未知用量记成 0。接入检查通过后才开始模型开发样本；正式保留集不提供逐题隐藏反馈给开发循环。

## 8. 成本预估方法

不采用排行榜上的美元数替吉光报价。API 价格、模型、缓存命中、推理 token、容器计费和失败重试均可变化；正式执行前把所用供应商价格页、查询日期与费率快照登记到 manifest。本文没有选定模型或抓取其报价，因此下例费率全部为**算术示例**。

对每道题每次尝试记录：未缓存输入 `Iu`、缓存读取 `Ir`、缓存写入 `Iw`、输出/推理计费量 `O`，及各自每百万 token 价格 `pu/pr/pw/po`。供应商把 reasoning 包含在 output 时不重复计算；未返回的用量标未知，并提供预算上限而不是填零。

```text
API成本 = (Iu*pu + Ir*pr + Iw*pw + O*po) / 1,000,000
容器成本 = Σ(阶段小时 * 该阶段容器每小时费率)
总成本 = 环境构建/下载/预检 + Σ(所有配置、题目、尝试的API与容器成本)
       + 独立重评分 + 存储/流量 + 固定策略内的失败重试
       + 人工审核小时*约定时薪
```

若按 vCPU/GB 分开计费，容器项改成 `vCPU小时*单价 + GB内存小时*单价 + GPU小时*单价`，不要再加一遍整机费。多轮 `resume`、被拒请求的已产生费用、构建缓存、gold 预检都要独立入账。独立重评分通常没有生成模型 token；整仓迁移的审计与六模型验证例外，必须另计 grader API。

**仅作方法演示：** 假设每题 200,000 输入 token、20,000 输出 token，不计缓存；输入 $2/百万、输出 $10/百万，则每题 API 为 $0.60。36 道开发题 × 2 个配置 × 1 次尝试 = 72 次，API $43.20；若每次 agent 20 分钟、评分 5 分钟，总容器 30 小时，假定 $0.25/小时则 $7.50，合计 $50.70，尚未计构建、gold、重试和人工。不是对任何真实模型或吉光耗时的测量或承诺。

扩大为 152 题、2 配置、1 次尝试即 304 次，使用同样假设只作缩放；若所有题重复 3 次则 912 次。TB2.1 官方每题至少 5 次的要求若用于那 10 题，需额外增加 `10*2*(5-1)=80` 次；10 题子集仍不能作为全套排行榜成绩。

**实际预估顺序：** 先在开发样本取每语言/仓库的 token 与阶段耗时分布，按样本量加权外推，并以 p50/p90 和预算上限给区间；不要只用成功短题平均值。并发受 `min(CPU可用量/每题CPU, RAM可用量/每题RAM, API限流允许量)` 约束；墙钟时间还包括尾部大题、镜像构建和评分队列。磁盘按共享镜像层、独有镜像、每并发写层和日志测量后预留；不能把 120 GB 建议当作保存所有基准镜像的上限。

## 9. 成绩、盲测与适用范围

每个发布结果至少包含：benchmark 名称/版本、数据 revision/config/split、题目名单及抽样方式、排除理由、agent 二进制/profile、模型版本与预算、平台/镜像、网络/命令策略、尝试数、评分器版本、原始终局和费用。按题给 resolved/reward，同时按语言和仓库汇总。

主指标建议使用每题第一次尝试的成功率，以及固定多次尝试下的平均单次成功率；如果报告 pass@k，应明确估计方法、采样数与选择方式，不把“多试取最好”叫 pass@1。对比同题结果时给配对差异和不确定性；题目在同一仓库内相关，小样本可按仓库做 bootstrap，不能把 24 道 Rust 题当作 24 个独立项目证明显著提升。工具效率、误报完成率、超时/授权停止率、成本/成功题可作为附加指标；成功数为 0 时成本/成功题记未定义。

公开解答对盲测有三层影响：训练时可能已见、开发时可能按公开题调参、运行时可能直接检索未来代码。分别记录模型暴露不确定性、开发暴露清单和运行隔离日志。可将未见于本轮开发的公开题称为“本地保留集”；若要更强盲测，需要另由评估方构造或保管未公开的新任务与测试，不在本次文档任务中创建。

测试通过只说明在固定环境与判据下达标。它不自动证明代码可维护、安全、性能符合所有工作负载，或会满足真实团队持续迭代。恢复、授权、证据过期、用户续作等吉光运行时能力仍由现有专项评估负责；标准 issue 集不能替代它们。

## 10. 本次文档检查与待实施项

本次核对了官方仓库/数据卡/论文、版本元数据和部分评分器源码。本地相对链接均可解析，代码块成对，样本数与冻结标识已静态核对；24 个不同的固定版本 GitHub 文件链接经 HTTP 检查均返回 200，新增文档没有空白错误。未验证任何 benchmark 在本机安装或可运行，未声称获取任何吉光标准集分数。

实施前仍须完成：所选题的确切 ID 与时间范围、依赖锁与镜像 digest、license/NOTICE 清单、gold/空修改预检、RefactorBench 实际测试收集与漏检审计、吉光 Linux 产物和容器命令桥、Harbor 适配器、预算审批所需的真实费率与开发样本成本。所有新实现另行立项，本轮只新增本文。
