# JG-0100 保留编辑所需源码并校准未完成响应的输入回执

[任务索引](../README.md) · [上次同题续跑](../JG-0099-bounded-inspection/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

在事件分页原题，V16 停在 `sqlite.rs` 的前 96 行，下一动作需要的 `EventStore::read` 实现在第 136 行。在长行搜索原题，GPT 读到了工作示例第 41–112 行，但前缀截断略过了第 111 行的结果读取。两条路径都应先用原账本查验实际投影，再用同一封存构建检验是否出现有效修改。

- [x] Flash 以实际保留的完整行和文件版本判断历史读覆盖。窄化过宽请求，保证读动作还有新行并留足写入和验收工具槽。
- [x] GPT 将同一工作用例的脚本、CLI 参数和结果读取保留在同一提示中。登记回归仍先复验。
- [x] 以原官方账本完成本地请求回放，再分别做一次官方有限续跑和原独立评分。
- [x] 按实际回执复算 GPT 的最后一次预检，核对有输入用量的未完成回复能否放行下一条修复请求。
- [ ] 两款模型从原题干净树运行并通过独立验收，在固定基准上比较。

## 实现

Flash V17 在首写阶段选择单个动作。优先派发已观察版本的实际编辑，同时允许受限补读点名文件。读取从请求中的首个未读行附近开始，带最多八行前文，并将执行范围限制为 96 行。完整结果能确定文件末尾或已读覆盖，截断的工具预览只证明其中完整返回的行。发生文件变动或不确定命令效果时，旧版本覆盖失效。实际调用与模型原批次不同时，回填一般工具观察，保留执行得到的最新版本号。

GPT V8 优先保留最新的同目录、版本稳定的同一工作用例。能放入额度时保留原读取范围。超过额度时分别保留首尾的完整行，并去掉另一份重复的源码预览。用于定向断言修复的可比用量单独计量。当前 Run 收到两份带输入用量的相近请求后，才按收据校准。这项校准仍为非 ASCII 输入留出额外预留，并继续核对供应商实际用量。

## 本地回放

复用旧样本的绝对工作路径和复制账本，通过本地协议夹具喂回官方曾提出的读取。Flash 原提议第 80–200 行实际归一为第 89–184 行，下一条请求里的源码视图包含第 136 行和版本编号。GPT 第一条修复请求保留了一段含 `--fake-script`、Fake 动作格式和 `status --events` 的完整兄弟用例。夹具使用单独的高预算处理无用量响应，不用于推断官方账单或额度。 [本地回放工具](evidence/checkpoint_projection.py) · [Flash 本地投影](evidence/flash-checkpoint-projection.json) · [GPT 本地投影](evidence/gpt-checkpoint-projection.json)

## 官方续跑和现存失败

| 路径 | 新增已知用量 | 独立结果 |
| --- | ---: | --- |
| DeepSeek Flash V17 · 事件分页 | 25,072 token，5 请求，累计 129,010 | 首次读到 `sqlite.rs` 第 136 行，之后补读了 `commands.rs`。未写入。 |
| GPT‑6.2 Sol V8 · 长行搜索 | 8,650 token，2 请求，累计 86,004 | 只执行了同目录搜索。第二次响应消耗全部 2,636 输出 token，带回输入计量但未形成可执行操作。公开行为、编译、格式通过。严格质量、独立行为和回归仍没有通过。 |

官方续跑共新增 **33,722 token**，两条路径最终都没有新补丁。桌面样本与 GLM-5.4 样本均使用已有存档。 [Flash 官方回执](evidence/flash/receipt.json) · [GPT 官方回执](evidence/gpt/receipt.json)

Flash 已发送的五个请求可以按实际字节数和预留重建。第二条请求保留 `sqlite.rs` 第 89–151 行。第四条请求的源码视图只保留 `commands.rs` 第 89–156 行。模型提出读取 `inspection.rs` 第 1–40 行。这一范围在账本里已有，但当轮可见源码视图没有它。V17 仍把它视为已读而拒绝。后续的读决策需要同时考虑账本里已确认的范围和模型当前实际看到的范围。 [官方请求源码范围](evidence/flash-v17-projection.json) · [模型原工具提议](evidence/flash-v17-actions.json)

GPT 第二个请求的实际输入是 2,782 token，输出达到 2,636 上限。提交前让具有最终用量的 `InvalidOutput` 响应也能形成输入样本。按这两份实际用量复算，原来剩余 9,350 token 时，要为输入估 12,302，并因最低输出 768 放不下而停止。新策略将下一条定向修复的输入预留降到 **6,272**，可留 **3,078** 输出。该对照只做请求组装，真实修复效果尚待复验。 [GPT 预算对照](evidence/gpt-input-receipt-replay.json)

## 复现与验证

- 官方续跑复用 [同一续跑与评分脚本](../JG-0098-checkpoint-context/evidence/continue_checkpoint.py)，使用 `flash-unseen` 和 `gpt-evidence` 两个检查点。候选二进制 SHA-256 记录在两份运行清单里。
- 在隔离检出应用 [GPT 预算回放夹具](evidence/replay-gpt-budget.diff)，构建 `jiguang-platform` 的 `trace_gpt_budget` 示例，给出该次官方 GPT 事件账本、输出路径及原任务工作树的 `AGENTS.md`。设置 `JIGUANG_SKIP_INCOMPLETE_RECEIPT=1` 可复算首次封存的退出条件。
- Flash 请求重建依次应用 [JG-0098 回放夹具](../JG-0098-checkpoint-context/evidence/replay-checkpoint.diff)、[V16 回放片段](../JG-0099-bounded-inspection/evidence/replay-v16-projection.diff) 和 [V17 回放片段](evidence/replay-flash-v17.diff)。构建 `trace_checkpoint` 后给出该次官方账本、协议回放、输出路径和项目说明。
- 格式、严格 Clippy、172 项 Rust 测试、固定离线任务 20/20、写后恢复 4/4、签名前缀夹具 8/8 通过。
