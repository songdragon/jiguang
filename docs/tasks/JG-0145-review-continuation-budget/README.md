# JG-0145 保留合同评审补读后的判断额度

[任务索引](../README.md) · [GPT 分页评审回执](../JG-0144-executable-regression-closeout/evidence/official/openai-events/receipt.json)

## 背景与原因

GPT-6.2 Sol 的分页补丁通过六项独立检查。在开启合同评审、预算 10,000 token 的续作里，第一次请求补查源码后实报 3,265。第二次请求的本地估算仍需 7,265 输入和 1,024 最低输出，剩余 6,735，评审停在做出判断之前。

## 目标与验收

保留当前快照、已经取得的相关源码和必须核对的交付要求。根据评审动作减少重复工具与证据的输入开销，并分别记录读后判断和继续修改的输出预留。以同一分页补丁和登记检查验收。

- [x] 回放原请求中的读取批次，记录替换前后第二次请求的字节、输入预留和留给模型的输出。
- [x] 用低预算和证据缺失的负例校验评审仍遵守必要的复读、写后复验与完成约束。
- [x] 以官方端点和同一检查点复跑，记录 GPT 的评审结论、实际修改、独立六项评分及供应商实报用量。

## GPT 评审续作

请求装配器在额度不足且已有变更源码时，先收窄为有界读取、精确编辑和请求输入，再缩短补丁及源码预览。仍不够一次带编辑能力的请求时，在没有未修改的明确任务文件的前提下发出只收判断的请求。该请求继续携带任务、项目指令和当前证据，要求在证据不足时明确给出缺口。运行时仍检查工作区快照与登记验收。最终构建还投影了当前任务版本写前已记录的行为失败。

本地协议回放重用原评审的五个读操作，使用合成用量控制剩余额度。剩余 12,000 时，旧构建无法发出第二请求，最低输入估算 13,997，输出还需 1,024。最终构建发出 10,705 字节，预留 10,833 输入和 1,167 输出，读取与精确编辑均保留。剩余 10,000 时走无工具判断分支，证据不足的脚本回复仍是 `NeedsInput`。剩余 1,000 时停止。 [协议回放](evidence/replay.json) · [复现脚本](evidence/replay.py)

同一个已获六项独立评分的 GPT-6.2 Sol 检查点，继续使用 10,000 本地 token 上限。首个改进版本把第二次请求的输入估算降到 6,152，和 1,024 最低输出合计仍超过余额。紧凑判断版本发出 9,086 字节的第二请求，预留 5,633 输入和 681 输出。GPT 实际返回 `NeedsInput`，具体要求核对 SQLite 在限量前应用 task、cursor 和 run 过滤的实现、超界游标行为与回归。它也缺少写前行为失败证据。最终构建补入该事实并通过离线重放。两次官方试验分别实报 3,686 和 6,034 token，分页补丁的 SHA-256 不变，独立评分仍是 6/6。 [工具收窄回执](evidence/official-gpt/openai-events/receipt.json) · [只收判断回执](evidence/official-decision/openai-events/receipt.json) · [独立评分](evidence/official-decision/openai-events/grade.json)

## Flash 搜索续作

原来的调用点提示少了返回 `()` 的 fixture helper。Flash 首次把 JSON 状态断言换成了整数断言，仍不匹配。定向修复现在保留 Rust 编译器首个有位置的期望类型与实际类型，必要时预读测试前缀。模型随后移除旧状态断言，保留启动成功、持久化搜索事件和实际结果断言。两次分别实报 2,841 和 3,972 token。 [首次回执](evidence/official-flash/deepseek-search/receipt.json) · [调用点回放](evidence/flash-replay.json) · [修复回执](evidence/official-unit/deepseek-search/receipt.json)

登记回归初次执行用了共享 `target` 里的旧 CLI 可执行文件。该文件没有已确认存在于当前源码的预览 helper 符号，独立重建的 CLI 有该符号。移开测试专用旧构建目录后，未修改候选补丁，同一登记命令通过。独立的新构建上，原候选回归通过；只在隔离副本中换回题目起始实现后，同一个模型生成的断言会因缺少匹配行失败。变异脚本现在每次在自己新建的构建目录里执行。 [构建身份](evidence/build-identity.json) · [同命令复验](evidence/registered-regression-recheck.log) · [模型补丁正负例](evidence/flash-mutation.json)

用原任务的公开要求补测多字节边界。从一个三字节字符重复构造的长行得到 516 字节预览，上限为 512。冻结该复现，格式化现有回归后用本地 Fake 刷新原登记检查。官方 Flash 在追加公开复现的续作里更新了工具说明，独立评分现为 5/6。公开行为、编译、格式、严格质量、生成回归均通过，隐藏行为仍失败。对同一个最后补丁复测仍为 516 字节。该续作实报 12,727 token。 [官方回执](evidence/official-boundary-run/deepseek-search/receipt.json) · [独立评分](evidence/official-boundary-run/deepseek-search/grade.json) · [公开边界复现](evidence/search-boundary-final.json)

本轮实报 29,260 token，其中 GPT 9,720、Flash 19,540。桌面基准继续沿用冻结证据。最终构建通过格式检查、严格 Clippy、240 项工作区测试、20/20 离线用例及 4/4 中断恢复。 [用量清单](evidence/plan.json) · [离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json)

同一份 5/6 的 Flash 补丁也通过了最新变异脚本的正负例。公开边界探针可重新构建当前候选并以退出码判定 512 字节要求。下一项用该证据继续修复 Flash 搜索，并为 GPT 的评审选择相关实现片段。 [最新变异结果](evidence/flash-mutation-final.json) · [边界断言](evidence/search-enforced.log) · [JG-0146](../JG-0146-search-preview-boundary/README.md) · [JG-0147](../JG-0147-review-evidence-selection/README.md)
