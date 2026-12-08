# JG-0019 复验 DeepSeek 实际任务与 Flash 思考恢复

[任务索引](../README.md) · [历史源码视图](model-budget-baseline.md#源码视图候选) · [上一轮实跑](openai-source-context.md)

## 背景与原因

在相同 `semver 1.0.28` 工作区和 130,000 token 预算下，Flash Messages V5 有单 Run
通过和预算耗尽的记录。复跑通过的一次也用掉 95,408 token。模型重复读取已看过的部分行段，
曾试图读取仓库外的验收脚本，导致同批后续调用跳过。在保持原有任务、验收和恢复规则的前提下，
验证更小的源码窗口能否给修改和验收留下空间。

## 目标与验收

- [x] 在同一公开项目、初始树、模型、总预算和独立验收器下对照，记录缩小源码窗口的效果。
- [x] `deepseek-flash` 通过正常 CLI 显式启用 Messages 思考模式。思考块与签名沿用私有回放和作用域校验。
- [x] 在原预算内通过公开项目的独立验收、三项官方固定任务和写后中断恢复。

## 过程与取舍

先试验 V6，将最新批次源码内联上限从 8 KiB 调到 4 KiB，将合并源码视图的单文件上限从
7 KiB 调到 5 KiB、全局上限从 14 KiB 调到 8 KiB。两次均在写入之前用满工具数，
其中一次反复读取相同文件版本的重叠范围。保留 V5 的源码呈现，并记录 V6 对照。

DeepSeek 的 Messages 文档列出了 Flash 的思考模式和完整工具回合回填要求。合成工具探针
确认官方 Flash 返回带签名的思考块及完整流终态。CLI 将 Flash 纳入显式 `--thinking enabled`
选项，沿用既有的私有回放、写后对账和默认关闭行为。
[DeepSeek Messages 文档](https://api-docs.deepseek.com/guides/anthropic_api/#returning-tool-results)

## 验证与结果

下表全部从同一 `semver 1.0.28` 初始 Git 树开始，使用 130,000 token、24 次工具调用、
同一模型和两项必需验收。仓库外的 Cargo 检查包含公开与保留行为用例，另有文档检查和改动范围约束。

| 配置 | 单 Run 结果 | 模型请求 | 已知 token |
| --- | --- | ---: | ---: |
| V5，关闭思考 | 通过 | 15 | 95,408 |
| V5，关闭思考，实验构建的同构建对照 | 预算耗尽 | 20 | 126,605 |
| V6，关闭思考 | 写入前用满工具，验收缺失 | 20 | 123,634 |
| V6，关闭思考 | 写入前用满工具，验收缺失 | 20 | 122,932 |
| V5，启用思考 | 通过 | 13 | 95,332 |
| V5，启用思考 | 通过 | 13 | 100,432 |

启用思考的两次各关联 12 个带签名的私有工具回合。逐项确认文件摘要和权限，
签名仅在私有记录中存在。两次均先复现失败，再修改解析与公开文档，最后通过外部验收。
这组样本用于确定可用配置。不同任务的完成率与耗时继续按模型和 Profile 分开记录。
[真实任务和用量回执](evidence/0019-semver-matrix.json) · [通过的示例补丁](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0019-focused-source-budget/evidence/flash-thinking-alpha.diff)

相同构建的三项固定任务全部通过。写后中断恢复沿用 V5 和思考模式，原 `edit_file` 执行一次、
对账一次，最后通过外部验收。macOS Rust 1.95 与 1.89 的锁定 workspace 测试均通过 78 项，
格式与 Clippy 通过。 [官方固定任务和写后恢复](evidence/0019-fixed-and-recovery.json)
