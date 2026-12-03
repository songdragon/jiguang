# JG-0130 让模型按已观察的行范围提交同一文件的多处修改

[任务索引](../README.md) · [真实的混合无效与重复编辑](../JG-0129-repeated-fixture-action-anchors/evidence/deepseek/ledger-summary.json)

## 背景与目标

同一条 Flash 回复找到了两个唯一锚点，同时又提交了一个重复的旧片段和多个无效替换，导致整批被拒绝。模型生成长旧文本、组装并去重补丁的负担仍在。需要把位置与源码版本交给工具验证，从同一原始版本原子应用多个明确的行范围。

## 验收

- [x] 使用当前观测版本和有限行范围接受一个包含多处修改的调用。版本过期、无效范围、跨文件、范围重叠和越界编辑遵循现有拒绝规则。常用的旧文本编辑继续可用。
- [x] 回放上述两处相同 Fake 动作并以新工具完成写入。校验错误字段，在写入后复验原回归、质量和独立评分。
- [ ] Flash 完整交付通过。
- [x] 继续用冻结题面和同一候选构建测 GPT-6.2 Sol、DeepSeek Flash 和 GLM-5.4 的两题冷启动结果，归档计费用量、独立评分与相对于桌面基准的缺口。

## 实现与离线回放

Fake 脚本解析失败时，若能读到完整的当前文件并找到仓库里相关工具的定义，吉光提供 `edit_line_ranges`。一次请求提交最多八个互不重叠的原始行范围，每段只给新文本。运行时验证版本、范围与当轮可见源码，从同一次读取保留原始未改动字节，合成一次精确替换，由原有散列保护和原子写入路径执行。旧工具继续用于其原有场景。

对可识别的 Fake 调用对象，吉光使用从同工作区读到的对应工具定义检查本次替换中的平铺字段，并能够识别被放进嵌套对象的额外参数。局部静态检查后仍执行登记验收。真实账本回放覆盖第 168、209 行，保留 `scope` 或重新包装 `arguments` 时均在写入前给出具体错误。[额外字段回放](evidence/scope-replay.json) · [嵌套字段回放](evidence/arguments-replay.json) · [回放脚本](evidence/replay.py)

## 官方结果

| 运行 | 已知 token | 结果 |
| --- | ---: | --- |
| Flash 长行搜索续作，初版批量工具，上限 11,000 | 7,933 | 两处都原子写入，仍使用不支持的 `arguments`。独立评分未通过。 |
| Flash 长行搜索续作，修正字段检查，上限 11,000 | 8,950 | 两条回归实际执行搜索。内层 `verify` 的 `cmp app.py` 失败，独立完整评分未通过。 |
| GPT-6.2 Sol 事件分页，从固定树冷启动，上限 30,000 | 27,256 | 写了 SQLite 层，未交付 CLI 参数和回归。独立评分未通过。 |

Flash 最后一份补丁单独复验了公开和独立保留行为及全目标编译，三项均通过，格式、质量与新增回归失败。Fake 脚本已经过了解析，两条测试实际调用搜索并得到匹配，随后在使用借来验收命令的夹具上停住。GPT 冷测收尾时 CLI 仍拒绝 `--run-id`，独立分项复验的编译、格式和质量通过，公开行为、保留行为和新增回归未通过。[Flash 用量与评分](evidence/deepseek/receipt.json) · [Flash 回归诊断](evidence/deepseek/registered-diagnostics.txt) · [Flash 分项](evidence/deepseek/component-checks.json) · [GPT 冷启动评分](evidence/openai-events/receipt.json) · [GPT 分项](evidence/openai-events/component-checks.json)

三次官方运行共实报 **44,139 token**。Flash 此次的两轮共 **16,883 token**，计入同题既有旁支的累计为 **109,480 token**。同一最终二进制用于最后一次 Flash 续作和 GPT 事件分页冷测。结果继续使用已冻结的 Antigravity 和 ZCode 对照。其余冷启动单元仍待运行。[首轮 Flash 账本](evidence/deepseek-initial/ledger-summary.json) · [最终 Flash 账本](evidence/deepseek/ledger-summary.json) · [冷启动基准清单](evidence/openai-events/matrix-manifest.json)

## Flash 的预算诊断

账本显示此次停止触发了吉光的单次续作总预算（11,000 token）。两次请求均收到正常响应，供应商没有报告上下文超限。第一轮发送 9,420 字节，实际输入为 2,461 token。写入和验收之后，第二轮发送 20,544 字节，实际输入为 6,152 token，发出前按 7,005 输入 token 和 1,361 输出 token 做预留。这一轮新增的上下文需要逐项量化，尤其是当前版本、验收诊断、工具定义和已解决的探索历史，同时把窗口上限、运行总额度和本轮输入输出预留各自记账。下一次付费前，用同一失败检查点离线对照，核对压缩后仍能定位并处理实际失败，且为修改和复验留出额度。[预算配置](evidence/deepseek/manifest.json) · [请求账本](evidence/deepseek/ledger-summary.json)

## 本地验证

格式、严格 Clippy、220 项 Rust 测试、离线 20/20、写后恢复 4/4 以及签名 Messages 回放通过。[离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json)

两个后续问题分别登记在 [JG-0131](../JG-0131-fake-fixture-verification/README.md) 和 [JG-0132](../JG-0132-cross-layer-delivery/README.md)。

后续同构建三模型冷启动及独立评分见 [JG-0132](../JG-0132-cross-layer-delivery/README.md#三模型同构建冷启动)。
