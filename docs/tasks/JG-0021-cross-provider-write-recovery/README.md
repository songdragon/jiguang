# JG-0021 双向跨模型服务商的写后中断恢复

[任务索引](../README.md) · [运行与恢复契约](../../production-agent-loop.md#回合与恢复契约)

## 背景与原因

吉光应允许用户在写入后中断的任务上显式换模型。此前已验证正常结算后切换 OpenAI 和 DeepSeek，
也已验证写入未结算时在同一服务商内换协议。两家官方服务之间的未结算写入仍缺一组端到端回执。

## 目标与验收

- [x] 同一候选构建分别从 DeepSeek Messages 切到 OpenAI Responses、从 OpenAI Responses
  切到 DeepSeek Messages，在原 Task 中继续已写入的文件修改。
- [x] 原写入只启动一次。恢复先结算原执行 ID，再请求目标模型。目标模型运行验收，最终快照与独立行为检查通过。
- [x] 恢复程序只向各子进程提供所选服务的密钥。回环检查确认切换连接时只回填可移植工具观测。

## 过程与取舍

用 SQLite 触发器拒绝第一次写入的结果提交，保留落盘修改和待对账的工具意图。
移除触发器后，由同一构建的新 CLI 进程带显式模型参数恢复。
评估脚本加入目标服务商和思考模式选项。CLI、内核和协议适配器沿用 JG-0020 中的候选构建。
 [复跑命令](../../../evals/README.md#写后中断恢复)

## 验证与结果

使用 JG-0020 的 macOS ARM64 Rust 1.89 候选产物，两个方向各执行两次并全部通过。
以下是加入事件顺序和快照断言后的回执。

| 官方 API 切换方向 | 对账事件 → 首次目标模型请求 | 原任务写入 | 目标验收 |
| --- | --- | --- | --- |
| DeepSeek Flash Messages（思考开启）→ OpenAI `gpt-6.2-sol` Responses | 29 → 30 | 1 次 | 通过 |
| OpenAI `gpt-6.2-sol` Responses → DeepSeek Flash Messages（思考开启） | 18 → 19 | 1 次 | 通过 |

两次复跑均保留原 Task 和工具执行 ID，目标 Run 明确连接到被中断的 Run。目标模型各执行一次
验收命令，验收前后指纹与终局指纹一致。仓库外的行为检查通过，实际 Git diff 仅修改 `app.py`，
且两条路径内容一致。DeepSeek 的签名回放文件在源 Run 或目标 Run 对应生成，文件权限和内容摘要已核对。
[官方 API 回执](evidence/verification.json) · [夹具 Git diff](evidence/app.diff)

同一产物通过 3 个 Responses 回环和 8 个 Messages 签名前缀回环。回环捕获的切换请求
保留工具观测，排除原厂商的调用 ID 和私有回放数据。三个参数校验用例、四种恢复参数组合和
按子进程隔离凭据的检查均通过。
