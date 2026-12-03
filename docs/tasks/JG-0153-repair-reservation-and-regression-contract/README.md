# JG-0153 给失败回归保留可执行的下一轮

[任务索引](../README.md) · [本轮三模型回执](../JG-0152-action-and-fixture-evidence/README.md#官方定向复测) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景

Flash 生成的搜索回归引用了仓库中不存在的 `jiguang_cli::test_support`。编译器已指出失败位置，吉光也读到了新测试，下一请求的预留却比本地余额多 40 token。GLM 在搜索题不断扩大读取范围，最后给出无变化补丁，本地余额无法支撑下一次请求。两个失败发生在供应商接收下一请求之前。

GPT 的冷启动补丁通过全部登记检查和独立验收。吉光还要执行对当前工作区的机器审查，所需预留超出本地余量，结果仍停在 `BudgetExhausted`。

## 目标与验收

- [x] 回放真实失败回执和当前源码，按 Flash 本地余额 6,406 token 复算预留。保留最新编译诊断、报错行、已观察到的测试入口和替换锚点。用本地协议桩验证收紧预算后只发出能容纳必要证据的请求。
- [ ] 用同目录已观察到的启动方式和导入，约束新回归采用实际存在的 CLI 契约。重放带虚构导入的回归结果，验证编译诊断能直接进入修复，并检查工具描述和新增回归都出现在最终改动中。成功必须由真实 CLI 运行与独立验收共同确认。
- [ ] 用 GLM 的搜索回执回放重复定位和无变化补丁。记录模型实际看到的函数范围与版本。缺行时只补目标函数需要的范围，获得连续源码后推动有效编辑。对照有效写入前读取次数、首次写入和累计用量。
- [x] 用 GPT 的真实终局回放写后机器审查。固定本地余量 6,565 token，保留完整补丁、原题和登记证据。验证同一预算内可以审查，拒绝结案、工作区变化或剩余额度不足时继续保留缺口。
- [ ] 离线对照通过后，以同一构建和固定预算复用冻结题面与独立评分。继续记录冷启动与检查点续作各自的结果。桌面成绩沿用已归档的输入、输出和补丁。

## Flash 离线预算回放

紧凑的回归修复请求会去掉空字符串和 `null` 字段。回放用已记录的模型工具响应和用量，并把账本中归一化的 `write_file` 还原为创建阶段接受的 `create_file`。真实 CLI 重新写入同一文件、运行同一登记测试并得到缺失导入的诊断。新请求从 10,575 降至 10,349 字节。回放逐项比较，项目规则、任务目标、诊断、版本与源码和 Fake 示例原文均保留，工具集与 thinking 设置相同。

本地协议桩采用通用保守估算。在同一受限额度下，旧构建发 4 个请求并停止，新构建发出第 5 个定向修复请求。在更紧的额度下，新构建仍会停止。用 Flash 正式适配器的公式对回放载荷复算，含最低输出的预留由 6,440 降到 6,327 token，可以放进原运行的 6,406 余额。回放只捕获该修复请求，记录的用量来自原回执和协议桩，新增官方用量为零。 [回放数据](evidence/flash-reservation.json) · [复现脚本](evidence/flash_replay.py)

候选通过格式、严格 Clippy 和 244 项 Rust 测试。

## GPT 完整差异审查

常规审查无法放入剩余额度时，完整且可核对的工作区差异可以直接用于只读判断。请求包含原任务、项目规范、完整差异和同快照上的登记检查证据，省去相同内容的历史观察与通过检查的长日志。OpenAI GPT-6.2 Sol 的定向审查使用同任务、同模型绑定的已计量编辑回执估算输入，保留原预留规则。截断或无法解析的差异仍走既有路径。

用已归档的分页补丁和事件重建检查点。旧构建预估 14,081 输入加 1,024 输出，未发出审查。候选的真实 Responses 序列化载荷保留全部差异，17,602 字节，预留 5,936 输入和 629 输出。协议桩分别覆盖审查通过、审查拒绝、调用中工作区变化和额度不足。通过时以原快照的登记证据结案。其他场景分别保留 `NeedsInput`、`Blocked` 和 `BudgetExhausted`。 [离线回放](evidence/review-replay.json) · [复现脚本](evidence/review_replay.py)

同一检查点上进行了 **一次** GPT-6.2 Sol 官方只读续作，实报 4,429 输入和 260 输出，共 **4,689 token**，工具调用为零。模型发现候选的回归对两个不同任务各建立一次运行，未验证一个任务的两次运行之间是否正确过滤。吉光保留 `NeedsInput`。候选差异哈希与上轮相同，独立评分复跑仍为 6/6。 [官方审查](evidence/review-official.json) · [续作事件](evidence/review-official-events.jsonl) · [独立复评](evidence/review-official-grade.json)

在单独副本里把分页实现改成只接受同一任务的第一个运行 ID，候选新增的 Rust 回归仍通过。用真实 CLI 查询第二次运行时，预期第一页从序号 12 开始，错误实现返回空页。该探针证明了机器审查指出的覆盖缺口。 [反例结果](evidence/review-counterexample.json) · [复现脚本](evidence/review_counterexample.py) · [审查后修复任务](../JG-0154-review-finding-continuation/README.md)

冻结的 Antigravity 与 ZCode 分页回归均在同一任务中调用 `resume`，并校验第二次运行的记录，其中也包含对过滤结果应用页大小的检查。吉光目前还需要补齐这项交付质量差距。 [Antigravity 补丁](../JG-0073-blind-self-development/evidence/desktop-baseline/antigravity-events/candidate.diff) · [ZCode 补丁](../JG-0073-blind-self-development/evidence/desktop-baseline/zcode-events/candidate.diff)

当前代码通过格式、严格 Clippy、245 项 Rust 测试、20/20 离线任务及 4/4 中断恢复。 [离线任务](evidence/review-offline.json) · [Messages 恢复](evidence/review-recovery.json)

## 搜索检查点续作

Flash 在原余量 6,406 token 下首次发出真实修复请求，实报 2,898 token。收到的编辑参数未通过校验，失败的回归保持原样。随后将已观察到的 Rust CLI 启动方式写进提示，保留原 JSON 契约。更新后的离线回放仍可在原预算内发出请求。 [官方回执](../JG-0154-review-finding-continuation/evidence/support-official/flash/receipt.json) · [启动提示回放](../JG-0154-review-finding-continuation/evidence/flash-launch-replay.json)

GLM 使用前轮已观察到的 `fn search` 位置作为引导，官方续作实报 4,681 token，从空补丁推进到工具说明，编译、格式和质量检查均通过。行为与新增回归仍缺，剩余 6,019 token 在估算 7,209 输入和 2,048 输出时停止。 [官方回执](../JG-0154-review-finding-continuation/evidence/support-official/glm/receipt.json)

Flash 同一余额续作已通过编辑参数校验并写入搜索回归。新的失败是回归文件缺少闭合括号，且独立评分缺少工具描述。修复预算和写后失败一并归档。 [写后检查点](../JG-0156-flash-repair-output/README.md)

GLM 对同一搜索检查点提交了两条有效实现替换。修复执行层后重放这份真实响应，公开和独立行为检查均通过，注册集成测试仍缺。 [实现写入及回放](../JG-0158-behavior-before-regression/README.md)
