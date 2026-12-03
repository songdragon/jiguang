# JG-0180 收敛 CLI 首写和配对修复请求

[任务索引](../README.md) · [统一冷启动矩阵](../JG-0179-complete-cold-matrix/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 目标与验收

- [x] 用原账本区分模型上下文容量、单轮输出限制和本地任务预算。复现 Flash 在 4,454 token 余量下的配对修复预检。
- [x] 发生明确的 CLI 契约失败时，基于当前源码把 GLM 的首写限定到一个依赖文件。覆盖声明恰好落在宽读末尾的情况。
- [x] 校验并沿用桌面基准的输入、可见答复、补丁和评分。后续吉光试验直接对照四份归档。
- [ ] 完成 Flash 和 GLM 分页的当前候选，补齐回归、故障注入和独立验收。核对 ZCode 项目列表后清理本轮测试项目。

## DeepSeek Flash 的预算与质量

DeepSeek 官方列出的 Flash 上下文容量为 1,048,576 token。本次分页试验的本地累计上限为 26,000 token。已通过行为检查的旧候选只剩 4,454 token。尝试配对修复时，实际运行在请求前停止，供应商实报用量为零。 [DeepSeek 模型列表](https://api-docs.deepseek.com/zh-cn/api/list-models/) · [预检账本](evidence/flash/original-remaining.jsonl)

配对修复提示现在要求函数和调用方同步编辑，参数值只保留一个来源。模型收到现行项目规则、验证要求、两处完整编辑片段及各自版本号。请求省去只对行编辑有用的源码行号和重复的工作区摘要。实际文件版本与精确替换仍由运行时校验。

用同一停止点回放时，旧版预留 3,558 输入和 1,024 输出，超过任务余量。修改后请求使用 3,307 输入预留和 1,147 输出预留，允许发送。试验使用离线回放工具捕获请求，未产生供应商用量。 [对照回放](evidence/replay.json)

对原候选的真实补充探针使用 5,500 token 上限。Flash 移除了九参数 Clippy 错误，编译和公开行为再次通过。严格检查随后报出一个未使用的变量和一处 `then` 应改用 `then_some` 的诊断。冻结的公开和留出行为均通过。存储格式、严格 Clippy 和分页回归共三项未通过，候选尚未达到交付门槛。 [真实探针](evidence/flash/quality-probe.log) · [补丁](evidence/flash/candidate.diff) · [独立评分](evidence/flash/grade.json) · [分项检查](evidence/flash/partial-checks.json)

## GLM-5.4 的首写阶段

原分页冷启动在首写前实报 24,703 token。多轮重复读取后，宽读的 200 行上限把 CLI 分支截在开头。旧运行时看到声明行就视为已取到足够证据。现在只有观察到后续代码或分支闭合才复用该读取，否则补读局部范围。对原账本的第一批工具结果回放后，首写请求从通用工具集收敛为一个存储文件及只读调用方。

约束来自登记行为检查和任务声明的路径。局部版本化编辑经原有校验绑定到对应 SHA-256，再交给基线模型已有的补丁执行路径。存储写入后使用当前快照检查编译，再按已观察到的公开方法签名投影 CLI 接线。原冷启动剩余的 1,297 token 在两版都不足以发请求。

两个定额真实探针合计消耗 7,504 token。首次探针读到了分发附近但未写入，第二次确认了存储方法的准确声明，仍未写入。第三次探针使用离线确认的单文件请求，实报 4,728 token，写入可编译的 `read_events_page`。运行时重跑行为检查，仍报告 CLI 缺少 `--run-id`。首写和编译证据已入档。 写后回放先补读当前存储签名，然后仅向 CLI 的三个文件开放编辑，编码请求约 6.9 KB。接线实报 2,173 token，三个文件均由模型写入，运行时记录了当前快照的公开行为通过。独立检查也通过了留出行为和编译。格式、九参数 Clippy 诊断和分页回归仍待收尾。 [分项检查](evidence/glm/wired-checks.json) · [首次探针](evidence/glm/first-probe.jsonl) · [第二次探针](evidence/glm/second-probe.jsonl) · [首写账本](evidence/glm/dependency-edit.jsonl) · [接线账本](evidence/glm/wiring.jsonl) · [完整行为补丁](evidence/glm/wired-candidate.diff) · [编译日志](evidence/glm/compile.log) · [对照回放](evidence/replay.json)

## 对照与用量

本轮复核了 16 份桌面产物的 SHA-256。可取得的原始答复与完整输入、补丁、独立评分一并归档。Antigravity 通过两题，ZCode 通过分页。GPT-6.2 Sol 的两份冷启动补丁通过独立验收，修复后的续作均取得机器 `Completed`。本轮没有重跑这些案例。 [桌面清单](../JG-0073-blind-self-development/evidence/desktop-baseline/manifest.json) · [三模型冷启动](../JG-0179-complete-cold-matrix/evidence/unified-cold.json)

本轮五次真实请求共实报 17,900 token，Flash 3,495，GLM 14,405。 [用量账本](evidence/live.json)离线验证通过 Rust 格式检查、严格 Clippy、271 项 Rust 测试、20 道 Fake 任务和 8 个 Messages 签名前缀场景。Fake 的四个中断场景均恢复。ZCode 的窗口查询返回 0，临时项目仍待核对与清理。
