# JG-0091 同一候选从干净树复测两道原题

[任务索引](../README.md) · [两道原题与独立验收](../JG-0073-blind-self-development/README.md) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

前面的定向回放验证了模型从已修改的状态恢复。其中 Flash 通过按行编辑修复了事件分页回归，GPT 从另一固定检查点完成了真实验收。从干净树通过整道原题还需验证从发现、初次写入、生成回归到最终结案的完整链路。

- [x] 四个样本使用同一个吉光二进制、固定 Git 起点、相同的原题正文和独立评分。验证冻结桌面输入、输出、补丁和评分的哈希，并仅复用桌面文件。
- [x] GPT‑6.2 Sol 与 DeepSeek Flash 各完成事件分页、长行搜索的一次独立运行。每题保留真实用量、首写、登记验收、终局、补丁和独立评分。
- [x] 对照历史吉光样本与冻结桌面结果。拆开工具链和模型结果，明确影响下一轮优化的可观察失败位置。

## 批次配置

吉光候选提交 `023c56b`，二进制 SHA-256 `21c4f695b8638fa20fc3448db940ac83ddd3bd52d62926403066961745c131a6`。工作树从固定 `82e187940ef6aed6758265ebb57a1ae57bc6da10` 的树 `458edf5e91293daa36dbc81686e9cb9c6d64c3b5` 创建。四次运行并行，运行用时仅作为各自记录。使用原来的 GPT Responses 和 Flash Messages V8 配置。此前的 GLM 官方样本继续保留在原矩阵中。

四个样本每个最多一次 Run、32 个模型请求、46 次工具、64,000 token、32,000 字节单次输入、6,000 单次输出 token 和 450 秒。配置批次用量上限为 256,000 token。预留和实际用量分别对账。历史原矩阵是每题 180,000 token 和 96,000 字节输入，跨批比较需要包含这个区别。

调用方登记原四项检查和一个写后触发的回归。分页回归要求十次新夹具通过，并保留顺序失败的事实；搜索回归使用原命名集成测试。两题均只授予格式化各自登记的新增 Rust 测试文件。原题文本和原独立评分器未改动。 [批次脚本](evidence/run_matrix.py)

## 完整交付结果

| 候选 | 题目 | 实际 token | 请求／工具 | 首次写入 | 独立评分 |
| --- | --- | ---: | ---: | --- | --- |
| GPT‑6.2 Sol | 事件分页 | 52,263 | 13／41 | 第 6 次请求 | 未通过 |
| GPT‑6.2 Sol | 长行搜索 | 50,879 | 12／31 | 第 6 次请求 | 未通过 |
| DeepSeek Flash | 事件分页 | 60,341 | 10／20 | 无 | 未通过 |
| DeepSeek Flash | 长行搜索 | 58,469 | 9／15 | 第 8 次请求 | 未通过 |

总用量 **221,952 token**，其中输入 211,810、输出 10,142。44 次请求全部有官方用量，零超额。四个样本均在吉光本地预检结算为 `budget_exhausted`，从未满足最终验收。四题都未创建登记的回归文件，冻结评分器在范围门给出失败。 [官方用量、账本摘要和评分](evidence/matrix.json) · [固定参数与桌面哈希](evidence/manifest.json)

| 保存的实际输入与输出 | 原题输入 | CLI 输出 | 最终补丁 |
| --- | --- | --- | --- |
| GPT · 分页 | [输入](evidence/openai-events/task.txt) | [输出](evidence/openai-events/run.log) | [补丁](evidence/openai-events/candidate.diff) |
| GPT · 搜索 | [输入](evidence/openai-search/task.txt) | [输出](evidence/openai-search/run.log) | [补丁](evidence/openai-search/candidate.diff) |
| Flash · 分页 | [输入](evidence/deepseek-events/task.txt) | [输出](evidence/deepseek-events/run.log) | [空补丁](evidence/deepseek-events/candidate.diff) |
| Flash · 搜索 | [输入](evidence/deepseek-search/task.txt) | [输出](evidence/deepseek-search/run.log) | [补丁](evidence/deepseek-search/candidate.diff) |

冻结桌面结果为 Antigravity 2/2、ZCode 1/2。本轮吉光两款模型各 0/2，尚未达到桌面结果。此前同一原题在 180,000 token 下，GPT 的两份补丁通过公开行为、保留行为、编译和格式，Flash 在更早的首写前停止。在此轮的 64,000 cap 下，Flash 搜索出现首写，三个写入都停在未完成的生产改动。预算、单次输入限制和候选共同变化，不能把差异归到一项优化。 [历史矩阵](../JG-0073-blind-self-development/README.md#桌面恢复与吉光实跑)

## 部分补丁重新验证

- GPT 分页新增了 CLI 参数和调用，但 `commands.rs` 的匹配和 SQLite 存储方法尚未补齐，编译报参数不匹配及缺少 `read_page`。
- GPT 搜索将调用改到 `search_preview`，还未实现该函数，编译失败。
- Flash 搜索新增了 `search_preview` 函数，原行预览调用仍在。编译通过，原公开行为和保留行为均失败。

以上均用原补丁离线验证，补丁哈希和原冻结评分没有变化。 [补充验证回执](evidence/partial-behavior.json) · [复验脚本](evidence/partial_behavior.py)

## 预算与调度诊断

两次 GPT 最后一次实际请求的输入预留分别为 14,593 和 14,330，官方输入对应 3,245 和 3,184。下一次预检时分别剩 11,737、13,121，却估算输入为 14,594、14,615。对每款模型，用另一道题观察到的最大输入 token／字节比，加每百字节 6 token 和固定 256 token 余量，在留出的 44 个实际回执上没有低估。将同一离线公式代入拒绝现场，两次 GPT 分别可留 7,125 和 8,455 供输出，均够原来配置的 6,000。Flash 分页可留 0，搜索只可留 587。四份样本局限于本批次的文本和工具输入，复算未改变产品策略，也未发出额外请求。 [预算反事实](evidence/budget-counterfactual.json) · [计算脚本](evidence/analyze_spend.py)

Flash 分页的 10 次编号读中有三次没有增加账本中已见的行，末次请求只获 283 输出 token 并被供应商截断。账本重叠不等于当轮可见性，仍需在离线回放确认是否发生无效重读。GPT 两题在首写后没有当前快照的通过检查，因此不会进入以已验证生产行为为前提的定向回归创建。这与部分补丁的真实编译失败一致。直接跳到生成回归只会留下半成品。下一轮的可度量目标分别是 GPT 保住真实可用的补写窗口，Flash 在首写前用更少历史和更稳定的输出推进生产改动。

输入预算改动、同预算官方复测和实际账本见 [JG-0092](../JG-0092-receipt-calibration/README.md)。
