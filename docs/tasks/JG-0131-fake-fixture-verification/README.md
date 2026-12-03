# JG-0131 修复 Fake 回归中失败的内层验收与结果读取

[任务索引](../README.md) · [实际诊断](../JG-0130-versioned-multi-range-repair/evidence/deepseek/registered-diagnostics.txt)

两处 Flash 回归均成功调用搜索，随后内层验收执行借来的 `cmp app.py`，而当前测试夹具生成的是长行、短行和超长查询文件。现有回归还通过 `status --json` 的推测字段读取工具结果。修复请求需要同时保留内层验收失败证据、实际测试输入与可用的持久化事件读取示例。

- [x] 从冻结 Flash 检查点回放，验证提示保留真实内层失败及同工作区观察的事件关联方式。
- [x] 对照回放写入前后各请求的消息组成、输入估计、输出预留和实耗。压缩已处理的工具结果与重复源码时，保留当前版本、失败命令、缺少的文件和未通过的验收项，并测量留给下轮修复及复验的额度。
- [ ] 用官方 Flash 完成原回归及独立评分，保留实际用量。继续从固定初始树运行最终候选并核对桌面基准。

## 首轮实现与结果

同一个 Rust 断言在不同阶段可以报告不同的失败。已读取完整当前版本时，循环识别登记回归输出中已实际运行的内层 `verify`，允许从 Fake 解析错误进入夹具验收修复，并继续拒绝重复尝试同一阶段。下一次模型请求用当前文件版本、失败命令、实际夹具写入和测试事件读取示例组装，只提供受版本和可见范围约束的批量编辑工具。空编辑现在会指出缺少的结构。仍由原登记命令复验。

固定真实检查点的离线对照采用本地端点的保守字节估算。相同 10,500 token 上限下旧版未发送请求。把旧版上限扩大后，完整请求是 14,318 字节，缺少内层失败原文与测试文件。新版最终实发 **9,329 字节**，保留这两项和事件读取证据，预留 1,043 output token。两次回放保留原始候选补丁。[初版回放](evidence/v1-replay.json) · [最终回放](evidence/v2-replay.json)

| 官方 Flash 续作 | 实报 token | 结果 |
| --- | ---: | --- |
| 初版聚焦请求 | 5,039 | 发出两轮。两次提案都因范围数量无效被拒，无写入。 |
| 补充编辑参数示例 | 5,426 | 首轮改动包含未显示行，第二轮通过范围校验并写入。验收仍引用不存在的 `app.py`，相对路径改成了绝对路径。结果读取仍从状态 JSON 取事件。 |

两轮各沿用首轮写后可用的 8,366 token 上限，合计实报 **10,465 token**。最终候选的公开行为、独立保留行为与编译通过，格式、质量、新增回归和独立完整验收未通过。下一次先离线验证修复请求是否覆盖完整的夹具创建、验收与事件读取链，并测试同一路径改写但仍缺失这个文件的失败情形。[初版官方回执](evidence/v1/receipt.json) · [最终官方回执](evidence/v2/receipt.json) · [诊断](evidence/v2/registered-diagnostics.txt) · [独立评分](evidence/v2/grade.json) · [分项](evidence/v2/component-checks.json)

Rust 222 项测试、严格 Clippy、格式、离线评估 20/20 及离线写后恢复 4/4 以及签名 Messages 恢复回放均通过。[离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json)

## 对照夹具与离线闭环

修复请求现在把内层比较命令中的文件名和同一源码实际可见的文件写入并列呈现。读取完整的验收、Fake 启动和事件读取函数后，仍按当前版本做行范围约束。吉光自己的集成测试给出事件的关联键，显示怎样从 `tool_started.intent` 关联到 `tool_finished.result`。已识别到内层验收失败时，优先修复对应回归，写入后先运行该回归再运行后续验收。

在固定搜索题的隔离副本重现了两条失败。单独手写的参考测试补丁使用实际生成的输入文件，关联持久化事件并检查预览属性，原两条 CLI 回归均通过。公开行为、独立保留行为、编译、格式和严格质量分项也通过。该补丁只用于离线验证诊断链。[参考分项](evidence/fixture/reference-component-checks.json)另一个实际执行 `cmp` 的隔离 Rust 回归由本地 Messages 夹具驱动，走完读取、一次版本化编辑、回归、后续验收和 Completed。没有模型 API 调用。[参考修复](evidence/fixture/reference-fixture.diff) · [参考结果](evidence/fixture/reference-fixture.json) · [回放脚本](evidence/fixture/replay.py) · [回放回执](evidence/fixture/loopback.json)

同构建的官方 Flash 搜索冷启动在生产代码编译时停止，还未进入该夹具修复阶段。[官方冷启动结果](../JG-0132-cross-layer-delivery/README.md)

本次吉光自身验证为 223 项 Rust 测试、严格 Clippy、格式、离线 20/20、写后恢复 4/4，以及签名 Messages 恢复回放。[离线评估](evidence/fixture/offline.json) · [签名恢复](evidence/fixture/recovery.json)
