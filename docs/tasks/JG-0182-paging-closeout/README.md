# JG-0182 完成真实分页续作与故障注入

[任务索引](../README.md) · [配对质量修复](../JG-0181-paging-quality/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 目标与验收

- [x] 在原工作区和原账本修复 Flash 和 GLM 的分页回归，保留各自的实现。
- [x] 验证局部质量请求和多文件格式化。格式化范围须来自当前失败证据和每个文件的精确授权。
- [x] 两份补丁使用同一独立评分器获得 6/6，拒绝同一个跨 Run 故障，并在通过验收的快照上取得吉光机器终审 `Completed`。

## 真实结果

| 续作候选 | 独立验收 | 首 Run 过滤故障 | 机器终态 | 本轮实报 token |
| --- | --- | --- | --- | ---: |
| DeepSeek Flash · 事件分页 | 6/6 | 回归检出 | `Completed` | 16,689 |
| GLM-5.4 · 事件分页 | 6/6 | 回归检出 | `Completed` | 24,211 |

Flash 为 Fake 脚本补回匹配的 `verify`，并删除无用的测试辅助代码。随后移除两处生产 lint。GLM 修复两处类型比较，并将 Fake 脚本写入已观察到的命令工作目录，保留同一 Task 的两次 Run。两个测试分别在原补丁上通过，在隔离副本的存储查询被限制为始终筛选首个 Run 时失败。评分和故障注入记录的补丁 SHA-256 一致。 [Flash 评分](evidence/flash/grade.json) · [Flash 故障注入](evidence/flash/mutation.json) · [GLM 评分](evidence/glm/grade.json) · [GLM 故障注入](evidence/glm/mutation.json)

Flash 的完整终审实报 6,563 token，GLM 实报 6,865。两份终审都使用各自通过验收的快照，终审没有执行代码编辑工具。机器差异去掉文件状态头后，与独立评分补丁逐字节相同。GLM 首次终审预检为 27,649 输入和至少 128 输出，高于当时 23,800 的本地额度，因此没有请求。随后仅补充终审额度，保留完整 diff。 [Flash 账本](evidence/flash/events.jsonl) · [GLM 账本](evidence/glm/events.jsonl)

## 循环改动

- 分页回归通过后只剩格式和质量时，Flash 的质量修复请求携带当前 lint 命中的源码和版本。离线对照中，同为 10,900 token 的额度，旧构建需要预留 11,873 输入加 2,048 输出。新版在 17,257 字节的请求内预留 8,757 输入和 2,143 输出，源码仅含定义和调用位置。真实请求成功写入两份源码并通过严格 Clippy。
- GLM 的 Fake 脚本加载错误同时投影命令调用点和文件创建位置。这样模型可用一个精确修改解决重复脚本参数导致的两次调用问题，并保留回归断言。
- 若续作时只有登记的格式检查失败，运行时解析当前快照的完整 Rustfmt 诊断。它为全部已修改、已授权目标准备独立命令，保留验证工具预算。只授权其中一部分时不会执行这批格式化。Flash 格式化两个文件，GLM 格式化三个文件。两份候选均在零模型请求下重新通过所有登记检查。另有真实临时仓库测试覆盖缺少一个授权时不写入和补足授权后自动完成。 [离线回放](evidence/replay.json) · [旧预检](evidence/flash-quality-preflight.jsonl)

## 基准复盘

Antigravity 提出的写后尽早验证，与本轮对齐的证据是测试写入后即执行回归，格式化后更新全部验证。ZCode 提出的按当前请求检查源码范围，与 Flash 质量请求排除无关回归源码、GLM 补入脚本创建位置相对应。固定题面上，Flash 和 GLM 的分页续作均达到两款桌面工具的独立验收和同一故障注入要求。续作含人工给出的限定诊断，和冷启动矩阵分开解释。当前证据无法比较冷启动或新任务上的整体胜率。 [Antigravity 复盘](../JG-0073-blind-self-development/evidence/discussion-antigravity.md) · [ZCode 复盘](../JG-0073-blind-self-development/evidence/discussion-zcode.md) · [原始冷启动矩阵](../JG-0179-complete-cold-matrix/evidence/unified-cold.json)

下一步是把已验证的质量、格式和终审策略用于未关闭的 Flash 与 GLM 搜索候选。搜索用同一独立检查和故障注入。之后用相同构建和额度补齐新一轮完整冷启动，并加入更长的跨模块保留任务，检验当前改动能否减少首次交付的重试和用量。

本轮九次真实请求合计实报 **40,900 token**。最终构建通过格式检查、严格 Clippy、273 项 Rust 测试、20 道 Fake 任务和 8 个 Messages 签名前缀场景。四个 Fake 中断场景均恢复。未重跑 GPT-6.2 Sol 或桌面应用的已归档用例。ZCode 窗口查询仍为 0，测试项目待能核对实际项目列表时清理。 [用量和摘要](evidence/usage.json)
