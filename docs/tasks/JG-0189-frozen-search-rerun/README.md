# JG-0189 三模型长行搜索冷启动复验

[任务索引](../README.md) · [旧构建对照](../JG-0177-scoped-regression-and-search-matrix/README.md) · [预算改动](../JG-0188-scoped-retry-budget/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

Flash 和 GLM 的长行搜索续作都已独立通过，Flash 已完成终审。续作使用既有工作区、工具账本和定位意见，首写与冷启动交付仍需独立验证。本轮把三个模型换到同一个新冻结构建，以 JG-0177 的原始任务和预算起跑。

- [x] 三模型从同一固定 Git 树开始，题面和登记检查只调整隔离路径。保存编译来源、二进制摘要、实际模型、预算、任务输入和可重放账本。
- [x] 对三个结果运行同一独立评分，记录交付范围、首次成功写入、终态与实际 token。两份部分补丁另跑六条技术检查。
- [x] 对照桌面归档和上次冷启动，从 Flash 的实际失败快照验证源码投影修正。

## 对照设置

吉光冻结构建的源码提交为 `1ed2959`。每个候选的上限为 26,000 任务 token、32 次模型请求、46 次工具、32,000 输入字节、6,000 单次输出 token，运行期限 450 秒。所有候选启用终审和相同的单文件格式化授权。使用 GPT-6.2 Sol 的 Responses、DeepSeek Flash 的带思考 Messages，以及 GLM-5.4 的兼容 Messages。 [运行器](evidence/run_cold.py)

## 冷启动结果

| 候选 | 交付范围与停止原因 | 首写实报 token | 冷启动实报 token |
| --- | --- | ---: | ---: |
| GPT-6.2 Sol | 写入实现和回归，漏工具说明。测试断言失败，续作预检仍需约 13,172 输入，剩余 8,525 | 12,762 | 17,475 |
| DeepSeek Flash | 首写前一次 6,000 输出耗尽，随后要求补充工具说明和调用处上方源码 | 无写入 | 19,099 |
| GLM-5.4 | 写入实现和回归，漏工具说明。测试变量遮蔽辅助函数，继续编辑需要预留 3,718 输入和 2,048 输出，剩余 4,284 | 11,189 | 21,716 |

三例都未通过完整独立验收，因此这批冷结果无可进入故障注入评分的补丁。GPT 和 GLM 均通过额外运行的公开和保留行为检查。GPT 还通过编译和格式，严格质量与注册测试失败。GLM 的编译、格式、严格质量及注册测试失败。Antigravity 的归档搜索独立 6/6 且故障检出 3/3，ZCode 归档未通过搜索。GPT 上一次冷启动是 6/6，本轮结果回落。GLM 在本轮首次写入更早，Flash 仍停在首写前。每个模型只采样一次。 [冷启动汇总](evidence/matrix.json) · [部件诊断](evidence/partial-checks.json) · [桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## Flash 已读取的调用处源码

运行时实际读取了同版本的 400–470 行与 653–716 行。原局部行为修复请求按调用点截取窄窗，保留了调用表达式和辅助函数，却遗漏了前面的参数、查询检查和控制流。运行时现在在调用点之前保留最多 48 行连续且已观察的同版本源码，保留原局部编辑约束。提示明确要求分步交付，当前工具调用先针对已定位的实现，再完成其他命名文件和回归。

截断后的离线检查点保留了账本中的真实用量和源码，补一条本地结算记录来触发续作。调用处可见源码从第 435 行扩展到第 400 行，包含第 401 行的 `query: &str`，同版本下辅助函数仍可见。请求体增加至 11,704 字节，触发既有的回执校准，输入预留由 5,073 降至 4,087，输出由 4,682 增至 5,668。用完整失败账本续作的额度仅有 6,901 token，原构建拒绝发送，新构建可用 4,053 输入和 2,848 输出预留发送局部请求。GPT 与 GLM 的终态额度问题仍可在离线回放中复现。 [回放脚本](evidence/replay_remaining.py) · [回放结果](evidence/replay.json)

真实 Flash 续作也只用了原冷启动余下的 6,901 token。一次请求实报 3,839，落盘首个实现，公开行为、保留行为、编译、格式和严格质量均通过。仍缺工具说明和注册回归，显式的一次请求限制结束运行，余 3,062 token。冷启动与续作的账本、补丁及结果分别记录。本轮总用量为 62,129 token，其中三组冷启动为 58,290。 [续作账本](evidence/flash-remaining-events.jsonl) · [实现检查](evidence/flash-remaining-checks.json) · [续作补丁](evidence/flash-remaining.diff)

桌面阶段的维护原则继续适用。先跑注册测试的建议已在两份实现首写后触发，测试文件仍要及时落盘。ZCode 提出的「区分真实缺失和历史裁剪」在 Flash 的失败上得到直接证据。下一轮优先压缩 GPT 的回归修复请求，并把 GLM 的局部编译诊断单独估算。 [Antigravity 复盘](../JG-0073-blind-self-development/evidence/discussion-antigravity.md) · [ZCode 复盘](../JG-0073-blind-self-development/evidence/discussion-zcode.md)

本轮代码通过 278 项 Rust 测试、格式检查、严格 Clippy、20 项 Fake 任务和其中 4 项中断恢复，以及 8 个 Messages 签名前缀场景。四份桌面样本摘要与归档清单一致。当前 Mac 屏幕锁定，ZCode 测试项目待能核对项目列表后清理。 [Fake 结果](evidence/fake.json) · [签名前缀结果](evidence/recovery.json)
