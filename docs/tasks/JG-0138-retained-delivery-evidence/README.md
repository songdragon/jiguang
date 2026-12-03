# JG-0138 保留接线补读与低预算回归交付证据

[任务索引](../README.md) · [上轮三模型实测](../JG-0137-current-edit-anchors/README.md)

## 背景与验收

GPT 补读了更宽的函数范围，接线请求仍只送回原来的定位片段。Flash 真实补丁通过编译和公开行为后，剩余 5,456 token，回归创建请求需要的估算输入和最低输出合计 5,732 token。GLM 兼容端点的字节估算也明显高于实报输入。

- [x] GPT 接线请求保留最近一次补读中的新增源码及其版本，继续携带诊断和原接线片段。
- [x] Flash 回归创建压缩精确重复的登记命令和可选示例，在原剩余预算内为创建留出 2,048 token，同时保留任务要求与项目指令。
- [x] GLM-5.4 官方 Messages 绑定在有足够同类回执后使用实测输入校准。
- [x] 从真实检查点记录 GPT、Flash、GLM 的续作结果及原独立评分。三个模型的完整冷启动能力仍需验证。

## 实现

接线请求在主声明、分发和相邻证据之外，保留最新一次有新增可见行的 Rust 补读。额外投影保留文件版本和有限的邻近上下文。接线编辑的输入回执按局部编辑计量，优先使用这组回执估算。在该组样本不足时沿用已有的保守估算路径。

缺失回归文件的创建首先尝试完整上下文。输入或 token 预算不足时，逐步缩短相邻回归示例，并移除本轮重复的元数据。完整任务约束、项目指令、登记验收要求、目标和已验证检查仍由同一运行时提供。只移除已经与登记 argv 逐项核对一致的命令清单。

GLM-5.4 在用户指定的智谱 Messages 官方端点继续使用保守字节估算初始化。取得可比用量回执后，复用同一绑定和任务下的校准逻辑。 [复现脚本](evidence/replay.py)

## 回放验证

同一 GPT 检查点重放后，`inspection.rs` 增加了第 41–69 行及版本，原编译诊断仍可见。请求从 15,535 字节增至 16,725 字节。Flash 用同一真实检查点及上轮剩余预算对应的输入字节限制回放，把回归请求从 12,556 字节缩到 6,500 字节。缩短后的同一示例仍随请求发送，任务正文、项目指令和创建工具保持一致。按官方 Flash 估算法，输入预留 3,378 token，加 2,048 输出预留共 5,426 token。 [回放结果](evidence/replay.json)

最终构建通过格式、严格 Clippy、229 项 Rust 测试、离线评估 20/20、写后恢复 4/4 和签名 Messages 恢复回放。 [离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json)

## 官方续作

GPT 与 Flash 使用最终构建，GLM 的两次调用使用较早构建，包含同样的 GLM 校准代码。续作沿用各自已登记的检查点和完整独立验收。三个模型均未通过完整验收。本任务共实报 **35,411 token**。 [检查点和构建清单](evidence/official-plan.json) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

| 模型 | 实报 token | 直接观察 |
| --- | ---: | --- |
| GPT-6.2 Sol | 12,859 | 第三个请求以局部样本把输入预留降至 5,680 token，该请求实报输入 4,221。三次请求均继续读取，未写入。 |
| DeepSeek Flash | 2,275 | 原 5,456 token 上限内发送了 6,500 字节的创建请求，为输出预留 2,078 token。真实写入了 `search_preview.rs`，随后登记回归因字符串未闭合编译失败。 |
| GLM-5.4 | 20,277 | 精确放行请求的只读 grep 后，第三次请求使用校准，把 10,547 字节的输入预留降到 3,528 token，实报输入 2,641。随后停在步骤与 token 预算，未写入。 |

[GPT 回执](evidence/official/openai-events/receipt.json) · [Flash 回执](evidence/official/deepseek-search/receipt.json) · [GLM 初次续作](evidence/glm-preapproval/glm-search/receipt.json) · [GLM 校准回执](evidence/glm-calibration/glm-search/receipt.json)

Flash 写出的回归用截断片段拼出了重复的字符串结尾，也没有实际运行测试目标中的 CLI 工具。下一轮应从已观测的 sibling 测试中保留完整的 Fake JSON 和 CLI 调用契约，再度量回归真正执行与通过的样本。GPT 的下一道验收应检查增加可见证据后能否让下一轮从读取推进到最小接线写入。GLM 的下一道验收应检查只读搜索和已读取证据能否在校准后的预算里推动第一处写入。

[JG-0139](../JG-0139-executable-regression-and-cli-repair/README.md) 记录了三组续作的独立评分。GPT 实际完成了接线写入，Flash 实际修复并通过了登记回归，GLM 在写入前遇到本地预算限制。
