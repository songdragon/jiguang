# JG-0142 约束定向编辑范围并验证搜索补丁交付

[任务索引](../README.md) · [上一轮官方续作](../JG-0141-preflight-edit-evidence/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

GLM-5.4 的编译修复改名了无关的 `observation` 方法。它正好出现在调用处源码范围的最后一行，文件 SHA-256 校验仍然通过。Flash 已修复语法错误，搜索实现仍有严格质量问题，工具说明也从未进入定向编辑请求。

- [x] 用记录的 GLM 错误补丁做前后对照，核对副作用发生前的校验。
- [x] Flash 的定向请求保留完整故障函数、调用区、尚未修改的任务文件和版本前置条件。
- [x] 使用同一候选构建分别从冻结检查点执行 Flash 和 GLM 续作，保存写入、检查结果和独立评分。

## 实现

定向编辑请求保存实际投影的文件、版本或 SHA-256 与连续源码区段。运行时在执行整个响应中的任何工具之前，核对每条替换的 `old` 字符串及对应文件前置条件。编号有间隔的范围不会拼成一个可编辑片段。现有执行器继续检查工作区文件版本、唯一匹配和重叠替换。

对 Rust 缺失函数的定向修复，读取窗口能看到调用后紧邻的其他方法时，投影在该方法定义之前结束。如果定义的正是诊断所指的同名符号，投影保留定义并帮助模型区分关联函数调用和缺失实现。严格质量检查定位到源码时，从任务显式列出的文件中补读唯一的未修改伴随源码。验收到测试文件而且已经观察到同目录 Fake CLI 用法时，请求保留调用契约，要求运行实际 CLI 并断言记录的工具结果。

## 离线对照

同一 GLM 检查点与同一记录的 `apply_patch` 回复，旧构建启动 `apply_patch` 并更名 `observation`。新构建返回 `InvalidOutput`，文件补丁保持原始字节。Flash 请求在模型调用前新增 `tool_specs.rs` 第 1–36 行，并扩大了包含辅助函数的 `tools.rs` 诊断范围。工具依然只提供版本编辑和请求输入。

[回放脚本](evidence/replay.py) · [前后对照](evidence/replay.json) · [继续修复的请求回放](evidence/closeout-replay.json)

## 官方续作

第一组 Flash 从上一轮语法已经修复的检查点续作。GLM 从缺少 `search_preview` 定义、尚未误改 `observation` 的检查点重放。测量保留原登记检查与独立评分，另存这次模型写入的补丁。

| 模型 | 实报 token | 工作区变化 |
| --- | ---: | --- |
| DeepSeek Flash | 10,011 | 第一个请求修复 `tools.rs` 的质量及格式问题，公开行为、编译、格式通过。登记回归退出 0，但测试只构造了 fixture。严格质量仍失败，工具说明未更新。第二个请求只读。 |
| GLM-5.4 | 4,571 | 一个补丁写出 `search_preview` 定义，保留 `observation` 原名。定义落在 `impl` 内，裸函数调用仍导致 E0425。 |

[构建与检查点](evidence/plan.json) · [Flash 回执](evidence/official/deepseek-search/receipt.json) · [GLM 回执](evidence/official/glm-search/receipt.json)

第二组以第一组候选为起点。Flash 的请求包含测试文件和工具说明，模型仍要求读搜索实现和同目录的 Fake CLI 示例。GLM 的请求保留了相邻的同名定义，模型将裸函数调用改为关联函数调用。编译、格式和严格质量通过，公开长行行为仍失败，登记回归文件仍缺失。两份补丁均未达到独立评分要求。[Flash 回执](evidence/closeout/deepseek-search/receipt.json) · [GLM 回执](evidence/closeout/glm-search/receipt.json)

另对 Flash 的同一补丁运行了评分组件。公开行为、编译和格式通过，独立隐藏行为和严格质量失败。回归测试进程退出 0，但当前测试没有行为断言。[组件复验](evidence/flash-components.json)

### Flash 压缩对照

两次续作用同一个补丁、13,000 本地 token 上限、一次模型调用。对照构建在任务事实中附带了 4,695 字节的已读示例。实际请求从 16,855 增至 22,213 字节，输入预留从 7,703 增至 9,499 token，给输出的额度从 4,500 减至 3,501 token。模型仍然请求查看相同文件，工作区字节一致。这个提示词试验已撤回，保留复现补丁和回执。[离线回放](evidence/fixture-replay.json) · [回放脚本](evidence/fixture_replay.py) · [试验源码差异](evidence/fixture-experiment.diff) · [官方回执](evidence/fixture-official/deepseek-search/receipt.json)

本轮五次续作共实报 28,648 token。Flash 最近两次均成功发出请求，终点为 `NeedsInput`。第一组 Flash 达到两次模型调用上限时，本地任务预算还剩 5,489 token。GLM 第一组随后被本地预留拦截，日志分别记录了剩余任务额度、估算输入和最低输出。后续评估应分别记录模型上下文上限、本地任务预算、估算/实际输入、输出预留与调用次数。[用量和检查点](evidence/plan.json)

## 工程验证与后续

`cargo fmt`、严格 Clippy、全工作区 236 项测试通过。Fake 离线评估完成 20/20，其中中断恢复 4/4，零误报完成。签名 Messages 恢复回放覆盖了同配置、切换配置、冲突和恢复预算。桌面基准沿用已归档的同题结果。下一项验证缺少源码时的限域读取与预算，避免扩大每次请求。[离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json) · [JG-0143](../JG-0143-scoped-verification-read/README.md)
