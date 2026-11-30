# JG-0001 真实模型 Agent Loop 基线

[任务索引](../README.md) · [设计](../../production-agent-loop.md) · [可行性评估](../../agent-loop-feasibility.md)

## 背景与原因

通过普通 CLI 和官方模型实跑。保留初始 Git 树、Task/Run 标识、预算、模型调用、写入、验证、diff 和独立验收结果。

## 目标与验收

- [x] 单文件修复和跨文件任务由模型自行选择动作。
- [x] 至少一题记录验收失败后的自主修正。无凭证或服务失败时记录具体阻塞，保留可复跑命令。

## 过程与取舍

先以现有 Rust CLI 记录基线，再复用同一夹具比较后续设计。

新增 [真实运行入口](../../../evals/live.py)。每题创建独立 Git 仓库，验收只执行固定的仓库外检查器。检查器支持小型纯函数的受限语法，外部验收使用附加输入，跨文件题还替换配置默认值来检验实际依赖。`run` 收到目标和约束，模型决定工具动作。

DeepSeek 在内置 demo 开场和两道基线题中返回多调用响应。普通 `run` 的可查事件记录了三次 `invalid_output`，随后重试成功。该行为推进 [JG-0003](../JG-0003-tool-batch-runtime/README.md) 的验收优先级。

## 验证与结果

2026-11-30 在 macOS arm64、Rust 1.95.0 构建 `7aa7b61`，使用官方 DeepSeek Responses、`deepseek-flash` 和 `reasoning.effort=none`。三个普通 `run` 均退出 0，提交了成功验收和非空 diff，外部行为验收与文件范围检查均通过。

| 用例 | 请求数 | 已结工具数 | 多调用被拒 | 可查证的结果 |
| --- | ---: | ---: | ---: | --- |
| `age-boundary` | 5 | 4 | 0 | 修正单文件边界，独立行为检查通过 |
| `boundary-regression` | 8 | 6 | 1 | 先复现失败，随后自行修改和复验通过 |
| `cross-file-default` | 9 | 6 | 2 | 修改两个文件，验证配置引用及显式零值 |

[基线摘要](evidence/deepseek-responses.json)包含代码和二进制指纹、Task/Run ID、预算、用量和具体工具状态。[验收回执](evidence/deepseek-responses-verification.json)保留验证事件、退出码、快照和实际 diff。完整 SQLite、事件、验证日志及产物存放于本机 `/private/tmp/jiguang-live-20261130-baseline`，已检查产物引用可读。

相同代码、配置和预算下，`deepseek-v4-pro` 通过 1/3。单文件题先遇到多调用和搜索路径参数错误，随后完成。复现题提议运行 `ls -la` 并停在待授权状态。跨文件题连续三次返回多调用，触发失败终局，未执行工具。两个未通过的任务均未误报完成。完整证据位于本机 `/private/tmp/jiguang-live-20261130-v4-pro`。 [V4 Pro 对照基线](evidence/deepseek-v4-pro-responses.json)

格式检查、Clippy 和 16 个 Rust 测试通过。Fake 评估 20/20，四个中断用例均恢复。OpenAI 官方配置因当前环境缺少 `OPENAI_API_KEY` 尚未实跑，见 [同题复跑命令](../../../evals/README.md#真实模型基线)。
