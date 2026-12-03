# JG-0132 在跨层冷启动任务中及早覆盖剩余交付项

[任务索引](../README.md) · [GPT 冷启动账本](../JG-0130-versioned-multi-range-repair/evidence/openai-events/ledger-summary.json)

GPT 分页冷测在正式独立评分前修改了 SQLite 实现，但没有接入 CLI 参数。实际可见行为已经报告 `status` 拒绝 `--run-id`，后续仍花了预算读取多份文件和搜索，直到剩余 2,744 token 停止。需要让循环在获取最小证据后按仍缺失的对外入口和独立回归安排行动。

- [x] 用真实 GPT 冷启动账本核对首写后未完成的 CLI 契约，回放并验证保留当前快照的失败证据。
- [ ] 在同一冻结任务的冷启动中验证首写后的下一次编辑覆盖对外 CLI 契约，并通过独立验收。
- [x] 使用同一候选构建在两道冻结题上验证 GPT-6.2 Sol、DeepSeek Flash 和 GLM-5.4，按完整独立评分和逐阶段用量比较。桌面基准沿用已保存的工作区补丁和原评分。

## 回放结果

固定到原冷启动的 SQLite 部分变更，旧请求在继续执行时带有任务和文件名，丢失了当前快照上 `--run-id` 被拒绝的原文。Responses V9 现在保留最新登记 behavior 失败的有限日志尾部，要求证明与当前任务修订、登记命令和工作区快照一致。在已有工作区改动时，提示优先追踪失败的对外入口，并从任务正文移除重复的验收命令串。过期和已通过的证据不会触发这条提示。

同一检查点的本地对照中，请求从 **15,340** 降到 **14,011 字节**。新版带有原始错误和命名 CLI 入口，保留工作区补丁。该对照回放未使用 GPT API。CLI 和测试交付另由下方冷启动验证。[回放证据](evidence/replay.json)

## 三模型同构建冷启动

六例使用同一二进制和固定初始树、统一登记检查与交付复核，每例上限 26,000 token。GLM 使用用户指定智谱 Messages 端点。Antigravity 和 ZCode 的四份对照沿用冻结输入和输出，清单哈希全部复核。本轮官方 API 合计实报 **118,278 token**，六例均无计费回执缺失，独立验收 0/6。[冻结清单](evidence/cold-matrix/manifest.json) · [完整矩阵](evidence/cold-matrix/matrix.json)

| 模型 | 事件分页 | 长行搜索 |
| --- | --- | --- |
| GPT-6.2 Sol | 24,328 token。写了 SQLite 层，仍缺 CLI 接线和回归。 | 21,714 token。读取与搜索，没写入。 |
| DeepSeek Flash | 21,109 token。工具批次混入请求用户输入，拒绝后预算不足，没写入。 | 24,092 token。写入搜索实现，编译发现 `preview_match` 缺失。修复请求达到输出上限。 |
| GLM-5.4 | 10,435 token。重复验证和已读取的源码，进展停滞。 | 16,600 token。登记验收重复被当作普通命令，一次重复读取，没写入。 |

桌面对照的独立得分为 Antigravity 2/2、ZCode 1/2。本轮的工程差距仍集中在首个有效写入、写后跨层交付和小预算下的修复请求。下一轮先用六例真实账本回放三个决策。GLM 用登记验收 ID 驱动工具选择，压缩提示中的重复命令和已见源码。GPT 发现外部 CLI 契约未满足后，需要给命名入口及最小版本源码安排明确的下一步。Flash 的局部编译修复要实际写入缺失定义，把推理与代码输出额度分别观察。三处均由离线证据验证后再决定付费复测范围。[GLM 搜索日志](evidence/cold-matrix/glm-search/run.log) · [GPT 分页回执](evidence/cold-matrix/openai-events/receipt.json) · [Flash 编译诊断](evidence/cold-matrix/deepseek-search/registered-diagnostics.txt)

定向续作及重复验收、空编辑的回放见 [JG-0133](../JG-0133-focused-write-retries/README.md)。
