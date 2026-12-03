# JG-0123 创建回归前提供仓库现有测试惯例

[任务索引](../README.md) · [GPT 回归失败](../JG-0120-gpt-quality-preflight/evidence/regression-diagnostic.txt) · [Flash 回归失败](../JG-0122-flash-unresolved-names/evidence/regression-diagnostic.txt) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与目标

GPT 和 Flash 的生产改动已通过公开与独立保留行为用例。GPT 的新增回归使用了当前 CLI 不支持的 `--prompt`，Flash 的新增回归仅含占位文本。两条续作都没有在生成回归前看到已有用例中可复用的真实调用方式。

从当前工作区同测试目录的已观察源码准备一个有界范例，供首次回归创建和失败后的定向修复使用。真实用例继续由原登记验收和独立评分验证。

## 实现与验收

- [x] 首次创建和定向修复前复用同目录已观察到的 Rust 测试。缺少范例时，利用既有只读工具列目录、读取一个候选，在同一文件版本内只调度一次。读失败、版本变化和无匹配路径均有覆盖。
- [x] 通过离线回放确认两款模型的请求均包含真实的 `run` 调用、位置参数、`--accept`、Fake 脚本与 `status --events`。GPT 的第一个错误定位到含 `--prompt` 的函数，Flash 的占位文件定位到第 1 行。编辑仍使用当前版本及受限范围。[创建回放](evidence/creation-replay.json) · [修复回放](evidence/repair-replay.json)
- [x] 从各自已有检查点运行同一构建，保持原题、工具与登记验收，逐例保存独立评分、补丁、日志和 token 账本。
- [ ] 两款模型在固定长行搜索任务中均通过完整独立评分。

## 真实续作

每例追加 22,000 累计 token 上限、32,000 输入字节上限、6,000 单次输出 token 上限。累计用量包括此前在同一道题上的冷启动和续作。桌面固定结果保持原始输入、答复、补丁和评分，本轮直接沿用。

| 模型 | 续作用量 | 同题累计 | 登记验收 | 独立评分 |
| --- | ---: | ---: | --- | --- |
| GPT-6.2 Sol | 14,631 | 55,405 | 回归失败 | 未通过 |
| DeepSeek Flash | 16,616 | 56,216 | 5/5 返回通过，回归执行 0 个测试 | 未通过 |

GPT 用实测范例改写了初次失败的调用。随后 CLI 报缺少 `--verify`，三轮紧接的模型提议被修复校验器拒绝，回归没有通过。[运行与预算](evidence/openai/manifest.json) · [日志](evidence/openai/run.log) · [诊断](evidence/openai/diagnostic.txt) · [用量与评分](evidence/openai/receipt.json) · [逐请求账本](evidence/openai/requests.json) · [原始补丁](evidence/openai/candidate.diff)

Flash 将占位文本改成了一行注释，登记的 Cargo 验收退出码为 0，但实际执行了 0 个测试。吉光仍判定五项验收通过并进入合同复核，暴露出回归门禁与独立评分标准不一致。合同复核仍未补齐题目要求的工具说明，尝试修改实现文件时，工具报告原文无法唯一匹配。剩余预算 5,384 token，最小可用复核请求预估输入 5,479 token，另需至少 1,024 输出 token，于发送前停止。账本最后一次成功请求为 13,019 字节，供应商实报输入 3,387 token，预留输入 6,638 token。差值表明需要对复核阶段的估算和证据体积进一步回放，单次差值不能推断下一请求的真实用量。[运行与预算](evidence/deepseek/manifest.json) · [日志](evidence/deepseek/run.log) · [用量与评分](evidence/deepseek/receipt.json) · [零测试输出](evidence/deepseek/regression-output.txt) · [逐请求账本](evidence/deepseek/requests.json) · [原始补丁](evidence/deepseek/candidate.diff)

两份候选均缺少题面要求的工具说明文件改动，独立评分在范围门禁停止。Flash 的候选还缺少实际回归用例。两份原始补丁的 SHA-256 均与独立评分记录一致。续作结果需与同一构建的冷启动矩阵分别比较。

全量 Rust 测试、格式、严格 Clippy、离线任务 20/20、写后恢复 4/4 和签名 Messages 恢复通过。[离线任务](evidence/offline.json) · [恢复回放](evidence/recovery.json)

零测试门禁、缺参数修复和受预算约束的范例压缩见 [JG-0124](../JG-0124-regression-execution-proof/README.md)。
