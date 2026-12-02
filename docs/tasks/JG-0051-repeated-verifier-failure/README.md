# JG-0051 提示同一工作区的重复验收失败

[任务索引](../README.md) · [重复调用来源](../JG-0050-terminal-token-estimate/README.md) · [验收独立评分](../JG-0040-long-self-development-evaluation/README.md)

## 背景与原因

GPT 在短请求预留试验中整组改了函数签名和调用方，行为与兼容性通过。后续三次
`quality` 都在同一工作区指纹上失败，均指向同一测试断言。运行时输出含用时及临时
路径，三个日志工件摘要不同，现有依赖工具结果完整等值的重复检测未识别该循环。
本轮冻结真实的最后补丁，对照显式提供重复失败及最近诊断能否切换到修复。
[冻结失败补丁](evidence/frozen-test-failure.diff)

## 目标与验收

- [x] 核对重复失败依据与工作区、任务修订、精确命令和退出码一致。不同日志仍可计数，
  成功、工作区改动或未决影响使旧计数不再有效。
- [x] 对两款模型在同一冻结断点和完整任务上运行独立评分。对照实际写入、再次执行相同
  验收、交付状态及用量。
- [ ] 若交付收益稳定，再验证公开题、协议回放和写后恢复。

## 对照设计

从 `aa4a3a6` 出发，两边都应用 JG-0047 的分页和 JG-0048 的验收日志尾部。候选在
GPT Responses V2 和 Flash Messages V7 的验收观察中增加 `repeated_failure`。
它只统计当前快照上的已结算、非零退出的同一登记命令。候选发送次数和最近失败日志
的 640 字节以内尾部，按 UTF‑8 边界截取，并标记为非可信工具输出。
同时提示优先定位或修改，有具体瞬态原因时仍可重试。允许工具、实际执行、账本、
预算和通过判据保持原样。
[候选增量](evidence/candidate.diff)

固定断点用已有运行器种下真实工作区。行为与兼容性通过，两次工程验收失败。通过
`--failed-check-attempts 2` 记录该设置，两组各使用 65,000 tokens。完整任务从干净
固定树开始，沿用每 Run 225,000 tokens 和最多三个 Run。

第二版继续保留次数和最新失败，只压缩旧回执的正文。必须有可回读的原始工件，才将
旧失败的内联日志换成简短说明。旧验收证据、原生调用配对及工件 ID 继续回放。带有签名
前缀或恢复上下文的组沿用原先呈现。
[压缩增量](evidence/compact.diff)

## 官方运行与重放

| 固定断点 | GPT‑6.2 Sol | DeepSeek Flash |
| --- | --- | --- |
| 对照 | 通过，48,522 tokens | 未写入，58,600 tokens |
| 提示重复失败 | 通过，54,185 tokens | 未写入，60,302 tokens |
| 同时压缩旧回执 | 通过，40,919 tokens | 未写入，59,702 tokens |

各格一次。GPT 压缩样本比本次对照少约 16% 的 tokens，6 轮请求完成。重放与各自
首请求编码长度一致，两个候选均向模型提供了次数和准确测试名。压缩候选在两款模型
首请求中各替换了一份旧日志，原工件仍可读。相较对照，首请求约减少 2.4 KiB。
[首请求证据](evidence/first-requests.json)

| 完整任务 | GPT‑6.2 Sol | DeepSeek Flash |
| --- | --- | --- |
| 同构建条件的历史对照 | 通过，411,644 tokens | 未写入，663,369 tokens |
| 提示重复失败 | 通过，510,131 tokens | 6 次写入，行为通过，未交付，663,558 tokens |
| 同时压缩旧回执 | 通过，284,783 tokens | 待复跑 |

GPT 压缩样本在第二个 Run 的首请求仍能看到兼容性此前失败两次。序号 185 按已结算
快照重放，实际 57,672 字节；只关闭旧日志压缩后为 58,129 字节。这个确定性差异
验证了压缩跨 Run 生效。整题耗用差值来自各一次真实运行，仍需重复对照。
[逐次回执](evidence/trials.json) · [跨 Run 请求证据](evidence/full-request-replay.json) ·
[历史对照](../JG-0049-grouped-versioned-edits/evidence/full-diagnostic-trials.json)

两版分别通过 103 和 104 项锁定测试、格式检查及严格 Clippy。新增测试验证日志变化、
命令与版本不匹配、成功和不确定效果的边界，以及保留旧日志工件。优先在独立于分页和
日志尾部的构建上复测压缩，再判断是否启用。Flash 的首写仍是主要缺口，另见
[源码视图字节与行为对照](../JG-0052-flash-source-view-allocation/README.md)。

## 复现

依次应用 [分页补丁](../JG-0047-focused-source-reads/evidence/candidate.diff)、
[日志尾部补丁](../JG-0048-verifier-log-tails/evidence/candidate.diff) 和本任务增量。
需要旧日志压缩时再应用压缩补丁。以上均用 `git apply --unidiff-zero`。

重放首请求时另应用 JG-0048 的[请求重放补丁](../JG-0048-verifier-log-tails/evidence/request-replay.diff)。
在压缩源码上追加[定点重放补丁](evidence/full-request-replay.diff)，指定
`JIGUANG_TRACE_CHECKED_REQUEST_SEQ=185` 可复核完整任务中的请求。另设
`JIGUANG_TRACE_DISABLE_FAILURE_COMPACTION=1` 和 `JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH=1`
以单独关闭旧日志压缩。其他输入为原事件账本、私有重放目录、已创建的输出目录和原
`AGENTS.md`。没有把原始模型请求写入仓库。
