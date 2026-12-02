# 吉光只读评审 · deepseek-flash

已单独执行内置 `verify {"criterion_id":"read-only"}`，退出码 0，`git status --porcelain` 为空；评审过程只读，未改文件、未构建、未联网。

## 核实到的现有机制（源码）

`crates/jiguang-cli/src/commands.rs`

- `execute_runs`（433–464）：只有 `RunOutcome::BudgetExhausted` 才接着跑下一轮。
- `continuation_stop_reason`（466–488）：`current = history[history_start..]` 只与本链里更早的 `earlier = history[chain_start..history_start]` 比较。
- `adds_progress`（490–506）：
  - `Verify` 只有在 `exit_code.is_some() && check.after == Some(&check.before)` 且证据在 `earlier` 中未出现过时才算进展；
  - 其他调用只要 `status == Ok` 且（非只读，或只读结果在 `earlier` 中未出现过）就算进展。

`crates/jiguang-core/src/run.rs`：`ModelTurn::Finish`（467–489）先取快照，再 `completion::gaps(&task, &history, &snapshot)`；`missing.is_empty()` 才 `Completed`，否则回灌差距，`completion_retries == 2` 或步数耗尽转 `Blocked`。`completion.rs` 有 `gaps`/`verified`/`assessments`，并有测试 `a_zero_exit_from_a_different_command_cannot_satisfy_the_check`。

据此可以确认，进展模型是"this exchange 有没有产生新结果"，而不是"离已登记验收状态是否更近"，并且存在一个与 JG-0033 目标相反的不对称：写后立刻做的合法验收（`after != before`）永远不算进展，而内容完全相同的重复写入永远算进展。

## 三项按影响排序

**1. 把续跑的进展判定改成"交付状态推进"（首选）**
- 原因：`adds_progress` 把 `effect != ReadOnly` 的每次成功写入都记为进展，重复写同内容可无限续跑；反过来，模型改完文件后跑登记 `verify`，`after != before` → 判"no new progress"，恰在最有希望收尾时掐断。JG-0033 的 README 写的是"新验收结果仍支持续跑"，当前实现没有覆盖这一点。JG-0032 记录的第 36 行 Gemma 运行（反复读重叠区间、三次无动作完成响应、登记验收从未执行）就是这种预算被消耗而非推进的形态。
- 最小边界：只改 `adds_progress` / `continuation_stop_reason` 两个私有函数，复用现有 `completion::gaps` 与账本快照摘要；判定键改为 (call, result, 工作区快照摘要) 在全链（`chain_start..`）内去重；`Verify` 只要在新快照上产生新证据即算进展；新增"连续 2 轮快照摘要不变 → 停止并给出 `no state change`"上限。不动工具层、协议层、预算参数。
- 可衡量验收：Fake Provider 夹具复现三例——① 只重复同内容写入的 Run 在第二轮即停，不再跑满 `max_runs`；② 写后 `verify` 退出码 0 的 Run 继续；③ 重复重叠读 + 无动作完成 → 以新停止原因结束且暴露"登记验收未执行"。三例均为确定性回归测试，并回放 JG-0032 Gemma 轨迹对比停止点。

**2. 把"验收差距"变成确定性补齐，而不是再问模型一次**
- 原因：`run.rs` 收到有差距的 `Finish` 后只是把 `gaps` 文本回灌并重试（最多 2 次），所以"连续三次无动作完成响应"最终以 `Failed` 结束、登记验收一次都没跑。差距信息已经在 `MissingCheck` 里，却仍依赖模型自觉。
- 最小边界：在 `run.rs` 判非空 `missing` 之后、回灌之前，若某差距对应内置 `verify` 且当前快照上从未评估，则由运行器直接执行该 criterion 一次并记账，结果再回灌；不新增模型轮次、不改 `completion.rs` 语义。
- 可衡量验收：固定回放中"验收至少被执行一次"从 0 变 1；断言自动执行恰好一次、不重复；`cargo test --workspace` 现有完成路径测试不变；无动作完成响应的轮数下降。

**3. 写后语义门，针对真实补丁质量**
- 原因：JG-0032 明确记录 `edit_file` 成功只证明字节替换（第 49 行），原版候选"误替换了相似的 `Action::Run` 分支头部"、定向复跑候选"留下错位的闭合括号"，两份都要靠离线编译才发现。工具层目前没有"替换成功 ≠ 语法仍成立"的检查。
- 最小边界：仅对本次替换涉及的 Rust 文件做一次轻量结构校验（括号/分隔符配平 + 替换区间所在 item 头部是否保持一致），失败则把错误作为可恢复的 `ToolStatus` 返回并附上真实 diff 片段；不引入编译器依赖、不做全量构建、不评判行为等价。
- 可衡量验收：把两份历史候选 diff 作为夹具，两份都必须被门拦下；DeepSeek 候选放行；对既有 `edit_file` 测试与误替换相似分支的案例各加一条回归。

## 首选与证明方式

首选**第 1 项**：它是唯一同时作用在"卡住""重复工具""浪费预算"三条线上的机制，两个模型都受限，改动落在两个私有函数上，且 JG-0032/JG-0033 已提供可回放的确定性证据。

证明方案：
- 固定真实任务：以 JG-0032 的 `revise` 提取为任务 1（基线 `6482388`、登记 `revise-equivalence`、外置 `evidence/check_revise.py` 的 12 组行为对照不变），再加一个 JG-0033 式自开发长程任务作任务 2，两份任务配置、Prompt、授权、预算、验收 ID 全部冻结。
- 独立验收：只认外置脚本与独立复验（格式、Clippy、workspace 测试、12/12 行为对照），不采信吉光自报 `Completed`。
- 两模型：GPT-6.2 Sol 与 DeepSeek Flash 各自保持现有协议/Profile/思考设置不变，只改吉光版本这一个变量，前后同配置成对比较。
- 指标：`Completed 且独立验收通过` 的比例、续跑停止原因分布、请求数/工具数/tokens、重复调用占比、改动文件数与目标文件外改动数、编译与对照通过率。每格至少 3 次运行报中位数与区间，按模型分别报差值，不做跨模型合并——JG-0032 第 86 行已指出单题无法区分模型、协议、Profile 和思考设置的贡献。

未做任何写操作；工作区指纹与基线一致（`7c69d47…`，HEAD `fed62c3`）。
