# JG-0105 行为失败修复与预算内复核结案

[任务索引](../README.md) · [前一轮](../JG-0104-pinned-edit/README.md)

## 背景与目标

GPT 已完成代码修正并通过全部登记和独立检查，剩下 6,549 token，却无法发出完整的结案复核。
Flash 已通过编译，公开行为检查发现转换越界。需要让反馈直接进入后续编辑和验收。

- [x] 保留 GPT 的复核写入和验证依据，让模型在同一工作区结案。
- [ ] 在前一轮遗留的 6,549 token 内完成 GPT 结案。该余额实际不足，见下表。
- [x] Flash 根据同一快照的公开失败及最近一次准确的编辑证据重新编辑并复跑该检查。
- [x] 冻结题面和独立评分，记录离线请求与官方工作区结果。
- [ ] Flash 生成有效的 CLI 集成回归并通过冻结的全部独立检查。

## 循环改动

结案请求从账本识别实际发生在合同复核阶段的文件修改。仅当该次是最近一次改动并且
登记检查已在同一快照通过时，允许在完整复核装不进预算后使用无工具的精简复核。它携带
原始目标、最后一次精确修改、当前通过的检查，以及从同一 diff 提取的修改后的相邻源码。
不足以支持结案时，模型仍可说明缺少的证据。

输出截断仍可产生真实输入回执。终局和普通复核的回执分开记录。同一任务、模型和适配器
的两份相近且用量相同的终局回执，支持对接近相同大小的请求降低输入预留。若输入超过估计、
回执缺失或模型配置改变，丢弃相应校准证据。按模型报告的总用量结算。

Flash 在编译已验证、登记行为失败、且最近一次编辑能从确切文件版本定位时，只对该文件
发出定向请求。行为失败时刷新过期的编译证据。行为通过后，单个缺失的注册回归文件可以
由限定路径的 `create_file` 交付，官方 Flash 将输出额度用于工具参数，写入后复跑登记检查。

## 官方结果

原始题面、批准的命令、隔离工作区与冻结评分未改。三次 GPT 预算受限的复核连续使用同一
补丁，前两次分别受 407 和 325 输出 token 截断，第三次给出缺少 UTF-8 对齐源码的理由。
三次实际用量为 1,786、1,704、1,921 token，共 5,411。剩余 1,138 token 已低于任一测得的
输入量，因此最后一轮单独限额 8,200 token，并补入同一已验证补丁中的实际相邻代码。

| 候选 | 新增 token | 结果 |
| --- | ---: | --- |
| GPT‑6.2 Sol · 最后一轮复核 | 1,968 | 6,595 字节，无工具。模型返回完成，CLI 报告 `Completed`。补丁哈希保持一致，五项登记检查和六项冻结独立检查仍通过。 |
| DeepSeek Flash · 修复 SQLite 转换 | 9,016 | 定向修改解决整数越界。行为断言推进至按运行筛选后的第一页与预期不同。 |
| DeepSeek Flash · 修复分页顺序 | 10,311 | 刷新编译证据后定向编辑，将筛选放在分页之前。登记公开行为通过。 |
| DeepSeek Flash · 生成集成回归 | 7,391 | 只开放登记路径，模型写入了 `placeholder`。公开和独立行为均通过，编译、格式、严格质量、回归未通过。严格质量还报告 CLI 检查函数参数过多。 |

GPT 本轮合计 **7,379 token**，Flash **26,718 token**，总计 **34,097 token**。
Antigravity、ZCode 和 GLM 沿用已保存结果。当前结论限于检查点续作。

[GPT 最终回执](evidence/gpt-context-live-receipt.json) · [GPT 复核底稿](../JG-0104-pinned-edit/evidence/gpt-candidate.diff) ·
[Flash 行为修复回执](evidence/flash-filter-live-receipt.json) · [Flash 最终补丁](evidence/flash-regression-live-candidate.diff) ·
[Flash 独立评分](evidence/flash-regression-live-receipt.json)

## 验证

离线协议回放核对了行为失败和版本化源码进入同一请求、回归只开放已登记路径，以及无工具
复核包含实际 UTF-8 对齐源码。最终构建通过格式、严格 Clippy、184 项 Rust 测试、
20 项离线任务、4 项写后恢复和 8 项签名前缀夹具。

[Flash 行为回放](evidence/flash-local-projection.json) ·
[Flash 分页回放](evidence/flash-filter-local-projection.json) ·
[Flash 回归创建回放](evidence/flash-regression-local-projection.json) ·
[GPT 结案上下文回放](evidence/gpt-context-local-projection.json)
