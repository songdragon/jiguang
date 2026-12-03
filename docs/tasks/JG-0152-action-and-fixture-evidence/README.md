# JG-0152 用已可见的源码推进编辑和可执行回归

[任务索引](../README.md) · [官方复测证据](../JG-0151-declaration-and-regression/README.md#官方定向复测)

## 背景与验收

三款模型都拿到了前一轮缺失的一部分信息。GPT 和 GLM 仍重复读取。Flash 创建了回归文件，真实 CLI 解析出验收参数与 Fake 脚本格式不匹配。

- [x] 用实际送模的路径、版本和编号行核对重复读取。完整锚点已到齐时让下一步进入小范围编辑，同时保留补回裁剪行或读取新版本的能力。
- [x] 用固定测试中的真实命令和动作数组提供可执行的 Fake 回归示例。明确内联 `--accept` 值和外部验收命令，断言通过持久化事件关联工具请求与结果。回放生成请求，并用实际 CLI 验证示例。
- [x] 先用真实账本的离线复现证明下一步减少空转。再以同一候选定向复测冻结用例，分别报告真实首写、独立通过、冷启动和续作结果。

## 离线对照

分页回放使用上一轮的真实任务和模型输出，再定向请求 `fn read(`。当 CLI 参数声明、分派、被调用的函数和它实际调用的依赖定义均进入同一请求时，候选改用版本化编辑提示。对应请求从 13,223 降至 11,671 字节，工具保留 `edit_file` 和 `request_input`。普通定向修复也会跳过当前请求里已完整可见的显式行范围。部分可见的范围以及写后读仍可执行。 [回放](evidence/replay.json) · [复现脚本](evidence/replay.py)

搜索回放复用 Flash 的真实生产编辑响应，提取候选送模的 Fake 示例原文，在新的 Git 工作区运行 `run` 和 `status --events`。真实 CLI 报告 `Completed`，登记验收成功。用 `execution_id` 关联已持久化的 `tool_started` 和 `tool_finished`，得到预期匹配行。全过程消耗 0 个模型 token。 [可运行示例](../../../crates/jiguang-core/src/context/fake_cli_fixture.json) · [回放](evidence/replay.json)

候选通过格式、严格 Clippy、244 项 Rust 测试、20/20 离线任务和 4/4 中断恢复。 [离线任务](evidence/offline.json) · [Messages 恢复](evidence/recovery.json)

## 预算口径

DeepSeek Flash 官方单次上下文窗口为 1M token。定向对照另设单次序列化请求 32,000 字节、每题跨轮累计 26,000 token、单次输出最多 6,000 token。吉光发送前按输入估算与输出预留检查当轮能否执行，再按供应商实报结算。复测中三款候选都由本地预留收口，所有已发送请求都有回执，供应商没有返回上下文拒绝。 [DeepSeek 官方模型说明](https://api-docs.deepseek.com/quick_start/pricing/) · [对照回执](evidence/comparison.json)

## 官方定向复测

从同一冻结 Git 树冷启动。三个案例使用同一候选构建、原题、原独立评分和原预算。独立通过由上轮 0/3 提高至 **1/3**，吉光自身完成数为 **0/3**。每例只运行一次。 [清单](evidence/official/manifest.json) · [矩阵](evidence/official/matrix.json)

| 模型与题目 | 实报 token | 进展与终局 |
| --- | ---: | --- |
| GPT-6.2 Sol · 分页 | 19,435 | 第 3 个请求后首次写入。修复新回归并通过格式化后的全部登记检查，最终补丁通过独立验收 6/6。机器审查还需要 14,081 输入预估与 1,024 输出预留，本地余 6,565，吉光报告 `BudgetExhausted` |
| DeepSeek Flash · 搜索 | 19,594 | 第 3 个请求后首次写入。公开行为和编译通过，多字节预览为 510/512 字节。新回归引用不存在的 `jiguang_cli::test_support`，工具说明缺失。下一次修复需要 5,422 输入预估加 1,024 输出预留，较本地余额 6,406 多 40 token，独立范围门槛未通过 |
| GLM-5.4 · 搜索 | 19,367 | 继续读取和定位，最后提交的补丁未改变内容。末轮实报输入 4,478 token，下一次请求预估输入 7,672、最低输出 2,048，本地余额 6,633。独立范围门槛未通过 |

本轮三题共实报 **58,396 token**，上轮为 **59,495**。首写从 1/3 增至 2/3。Flash 的公开多字节探针跟随实际补丁，独立评分仍使用整题门槛。 [用量对照](evidence/comparison.json) · [Flash 公共边界](evidence/flash-public-boundary.json)

固定桌面基准继续复用。Antigravity 两题均通过，ZCode 分页通过。此前 Flash 在搜索检查点续作达到 6/6。当前 Flash 冷启动仍有回归与工具说明缺口。 [桌面输入输出](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md) · [Flash 续作](../JG-0148-repair-progress-budget/README.md#真实续作)

下一轮先用现有回执复现三个短板。Flash 已有失败诊断与当前测试源码，需要给编译修复腾出预算。GPT 的全部登记检查已通过，需要给机器审查投影够用的当前补丁与证据。GLM 需要更快定位到可编辑的连续函数体，并从无变化补丁恢复。 [后续任务](../JG-0153-repair-reservation-and-regression-contract/README.md)
