# C 阶段 GLM-5.4 编码效果配对验收

**2026-12-06 · 两题四次运行 · 19 次实际请求 · 19 份完整用量回执**

[任务首页](../context-and-continuity/provider-evaluation-plan.md) · [逐次机器可读证据](evidence/0226-stage-c-glm.json)

后续对参数错误、只读探索和验收环境的归因与离线修复见 [JG-0227](../JG-0235-tool-validation-recovery/README.md#记录来源与演变)。下列分数保留真实运行当时的结果。

## 结果

C1 两个补丁均通过 SWE-bench 官方验收，两条循环均未完成交付。C2 两条循环均在首笔写入前停在命令审批，独立裁判收到空补丁。两题按独立补丁评分均为平局，完整交付为吉光 **0/2**、最小循环 **0/2**。

| 任务 | 循环 | 独立验收 | 运行终态 | 首笔有效写入 | 请求数 | 实报输入 / 输出 token | 费用折算 | 运行耗时 |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| C1 Flask Blueprint 空名称 | 最小 | 通过，修复 1/1，回归 59/59 | `NeedsInput` | 第 4 轮 | 9 | 23,972 / 737 | ¥0.212412 | 32.86 秒 |
| C1 Flask Blueprint 空名称 | 吉光 | 通过，修复 1/1，回归 59/59 | `Failed` | 第 2 轮 | 6 | 22,120 / 377 | ¥0.187516 | 20.38 秒 |
| C2 跨 Run 预算导出 | 吉光 | 空补丁 | `NeedsInput` | — | 1 | 2,184 / 58 | ¥0.019096 | 8.53 秒 |
| C2 跨 Run 预算导出 | 最小 | 空补丁 | `NeedsInput` | — | 3 | 18,798 / 266 | ¥0.157832 | 14.26 秒 |

实报 **68,512 token**，其中输入 67,074、输出 1,438。按 Messages 回执和公开费率折算 **¥0.576856 / ¥33**，账户账单尚未独立对账。19 次均报告缓存读取 0，均未报告缓存写入。无超额、缺回执、补跑或换模型。运行耗时含工具执行，独立裁判耗时在表外。 [智谱定价](https://docs.bigmodel.cn/cn/guide/start/pricing)

## 写入与收口

- **C1 最小循环。** 第 4 轮提交了有效修复。之后三次创建回归测试文件，都把 `expected_sha256` 的 JSON 空值编码成字符串 `"null"`。工具每次都回报新建文件的正确参数。最后模型改用 Python 命令写文件，未获给定授权，终态为 `NeedsInput`。
- **C1 吉光。** 第 2 轮提交了有效修复。第 6 轮的 `apply_patch` 缺少文件路径。评测入口把缺字段归为 `tool_write_outside_frozen_source_scope` 并返回永久模型错误，因此该次退出部分源于评测入口，无法据此判断生产循环收到结构化参数错误后能否恢复。两臂均未调用冻结的 `python-syntax` 验证工具，独立裁判直接在全新基线上验证了补丁。
- **C2 吉光。** 第一轮把 `ls`、`git status --short`、`cat` 同批提交给 `run_command`，未授权的首个 `ls` 就挂起了批次。**C2 最小循环**先执行 8 个只读搜索或读文件工具，第三轮改用 `run_command` 执行 `ls`，同样停在审批。两侧都有仓库专用的搜索和读文件工具。当前证据显示模型的工具选择触发了共享的审批规则，未推进到编码、编译或长任务收尾。
- 四组账本中零次完全相同的成功读取回执重复。C1 最小循环的三次失败写入是另外一类重复，已独立记录。最长单次实报输入为 9,718 token，C 阶段未观察到上下文裁剪或预算拦截。此前 B 阶段的近窗与恢复结论来自不同夹具。 [B 阶段结果](../context-and-continuity/stage-b-results.md)

## 冻结与对账

- 两臂使用候选 `799bb672fdad`、`baseline-v1`、官方 GLM Messages 和相同题面、工具契约、预算及命令授权，每臂单 Run。吉光使用产品循环、上下文策略和完成复核，最小循环保留原始历史。C1 先最小循环，C2 先吉光。发送端在 TLS 请求前记录方向 token 和费用预留，三次 `NeedsInput` 均按约定终止。
- C1 固定为 `pallets__flask-5014`，数据集 revision 为 `c104f840cc67f8b6eec6f759ebc8b2693d585d4a`，Flask 基线为 `7ee9ceb71e868944a46e1ff00b506772a53a4f1d`。禁网的官方 `swebench==4.1.0` 容器中，基线复现修复前失败 0/1 且既有回归 59/59，公开参考补丁为 1/1 和 59/59。 [SWE-bench 官方 CLI](https://www.swebench.com/SWE-bench/reference/cli/) · [Verified 数据集](https://huggingface.co/datasets/princeton-nlp/SWE-bench_Verified)
- C2 冻结 `jiguang status [TASK_ID] --budget-json`。本机独立裁判用参考补丁验证构建、格式、严格 Clippy、工作区回归及 CLI 的跨 Run、缺回执、缓存字段和只读兼容性。参考补丁通过，现有基线缺少此入口。两份模型空补丁在评分的第一关停止。
- 首笔真实请求前，C 的 8 项离线检查通过，涵盖两条 Fake 循环、超额与缺回执拒绝、断流后保留预留。用原始 SSE、发送前日志和补丁 SHA 离线复核全部 19 次逐次记录。请求体、SSE、补丁、工作区和裁判样本保留在本机，分别位于忽略目录 `evals/paired/.private-v1/jg-0226-stage-c-glm-20261206/`、`evals/paired/.private-v1/jg-0226-c-judge/` 和 `/private/tmp/jg0226-c-standard/`。 [逐次证据](evidence/0226-stage-c-glm.json)
