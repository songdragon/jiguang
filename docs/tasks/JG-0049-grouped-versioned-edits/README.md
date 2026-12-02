# JG-0049 多文件版本化编辑

[任务索引](../README.md) · [前一轮质量断点](../JG-0048-verifier-log-tails/README.md) · [长程独立评分](../JG-0040-long-self-development-evaluation/README.md)

## 背景与原因

在 JG-0048，GPT 改完函数签名后耗尽预算，调用方仍用旧签名。现有 `edit_file`
支持单文件多片段，也可以在一个模型回合分开发出多项调用。分开执行的请求在第二个
目标失败时可能留下跨文件不一致。需要比较模型能否一次提交关联文件，并借用已有
多文件补丁的统一预检及逐文件恢复。

## 目标与验收

- [x] 新工具接收多个文件版本，只在全部摘要、替换片段和权限通过后开始写。
  验证同一收据编号按文件解析、拒绝旧版本以及原生工具回放。
- [x] 对照两个官方模型在固定质量断点的实际选择，记录跨文件写入、独立验收和收尾状态。
- [ ] 交付收益稳定后再做完整任务、公开题和写后中断验收，决定是否进入主线。

## 候选设计

在 JG-0047 分页和 JG-0048 日志尾部的共同构建上，向 GPT Responses V2 和 Flash Messages V7
新增 `edit_files`。工具最多接收八个现有文件、合计三十二处准确替换。每个路径独立绑定
当前 `version_id`，再把组委托给已有的 `apply_patch`。在写第一份文件前会验证整组，
并保留原模型调用、效果及结算证据。如果进程在实际写入之间中断，沿用账本按文件核对，
恢复报告区分已应用与未应用文件。同一次成功结算的编号可用来分别引用每个已写文件的版本。
[隔离候选](evidence/candidate.diff)

本地 Responses 夹具验证签名和调用两文件成功更新、同一编号继续编辑每个文件，以及第二个
文件失效时第一个文件仍保持原内容。候选通过 103 项锁定 workspace 测试、格式和严格 Clippy。

## 两模型固定断点

同一冻结补丁和每 Run 65,000 tokens。所有试验使用相同工作区初始指纹与独立评分。
先用原工程诊断对照，再用改进后的工程诊断各跑一次。两个诊断批次分别保留。

| 公开工程诊断 | GPT 对照 / 分组候选 | Flash 对照 / 分组候选 |
| --- | --- | --- |
| 原 stderr 优先 | 0/1 / 0/1 | 0/1 / 0/1 |
| 同时保留两路输出尾部 | 1/1 / 0/1 | 0/1 / 0/1 |

GPT 在两个分组样本中都用一次 `edit_files` 修改 `inspection.rs` 和 `commands.rs`。
两份补丁均通过独立构建、行为、兼容性和隐藏验收，未完成工程回归。Flash 在新的分组
样本里写了两个文件，分别用单文件调用；原诊断批次没有写入。
[8 次逐次结果](evidence/trials.json)

## 工程诊断修复

GPT 第一份分组补丁的 `status_checks_json_reports_current_then_stale_evidence` 测试
失败，独立复跑确认为目标夹具中 `cmp` 未通过。原质量检查在 stderr 非空时丢弃 stdout，
模型只看到测试模块名。公开检查现在保留 stderr 与 stdout 的有界尾部，仍以子进程
退出码判定。原失败补丁继续失败，并能看到断言与测试名。此前通过的 GPT 补丁首次复跑
触发已有的 Git 子进程时序测试，原补丁原判据再次复跑通过。两个诊断回归测试均通过。
[诊断回归](evidence/test_quality_diagnostics.py) · [真实失败与通过对照](evidence/quality-diagnostic-check.json)

新诊断下，GPT 对照依次修复签名、调用与测试夹具，通过全部登记和独立验收，
用量为 54,535 tokens。该结果是单个成功样本。Flash 未完成质量断点。
保留项目验收脚本的诊断修复，分组工具留在隔离候选。现有输出与真实验收证据继续决定终局。
另见[最后一轮 token 预留对照](../JG-0050-terminal-token-estimate/README.md)。

另用已含分页和日志尾部的对照构建，从干净的固定树跑两款模型的完整长任务。
启用新的公开工程诊断，使用每 Run 225,000 tokens、最多三个 Run。GPT 以
411,644 tokens 通过全部登记和独立验收。Flash 未写入，耗用 663,369 tokens。
该组验证新诊断下的完整交付与首写状况，分组工具的完整任务验收仍待进行。
[完整任务回执](evidence/full-diagnostic-trials.json)

## 复现

在 `1ba2132` 依次应用 [分页补丁](../JG-0047-focused-source-reads/evidence/candidate.diff)、
[日志尾部补丁](../JG-0048-verifier-log-tails/evidence/candidate.diff) 和本任务的分组补丁。
使用 `git apply --unidiff-zero`。冻结质量断点使用 JG-0048 的 `--quality-patch` 输入。
两批公开验收器的摘要见各回执。
