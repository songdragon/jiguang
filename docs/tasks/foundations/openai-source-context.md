# JG-0018 在实际编码任务中保留 OpenAI 的有效源码上下文

[任务索引](../README.md) · [历史压缩和源码视图](model-budget-baseline.md) · [生产门槛](release-baseline.md)

## 背景与原因

用 `6413ace` 的 macOS arm64 优化构建和 `gpt-5.4-mini` 在固定的
`semver 1.0.28` 初始发行树执行跨文件任务。模型复现失败，修改了解析代码，
随后重复读取相同文件，补齐公共 API 文档前停在 `ProgressStalled`。
16 次模型请求共报告 120,459 token。第 2 至第 9 次请求各有约 29–41 KB，
第 14 至第 16 次被缩减到约 6 KB，已读源码无法持续呈现。

## 目标与验收

- [x] CLI 显式启用 `openai-responses-v1` 后复用源码视图、文件版本回执和最近验收事实。
- [x] OpenAI 严格工具 schema 和有序回填通过本地测试。现有默认配置、权限和完成判定沿用原有契约。
- [x] 同模型、初始树、预算和验收器复跑公开 Rust 任务，核对单 Run 是否完成及最终独立验收，
  并记录用量、耗时和失败原因。

## 过程与取舍

以现有可版本化 Profile 扩展有序 Prompt 的源码和工具呈现。OpenAI 的可空路径仍是 schema
中的必需字段，以 `null` 表达根路径。经过明确授权或已登记的验收继续走现有工具执行和证据链。
先保留显式选择，按实跑结果评估是否推广。

## 验证与结果

使用原构建和一个 macOS 优化候选，从相同初始 Git 树分别评估 `semver 1.0.28`，每种配置各实跑一次。
三个公开解析入口需要接受小写 `v`，保留原有解析行为，并同步两份源码的公开文档。
候选用行为检查复现原失败，以独立验收核对 wildcard、预发行匹配、非法前缀和修改范围。

| 配置 | 终局 | 请求 | 已知 token | 独立验收 |
| --- | --- | ---: | ---: | --- |
| `gpt-5.4-mini`，原构建默认 | `ProgressStalled` | 16 | 120,459 | 解析修改后停顿，公共文档未修改 |
| `gpt-5.4-mini`，显式 Profile | `Blocked` | 21 | 120,267 | 用满 24 次工具，验收未齐 |
| `gpt-6.2-sol`，候选默认 | `Completed` | 6 | 37,690 | 通过 |
| `gpt-6.2-sol`，显式 Profile | `Completed` | 6 | 23,814 | 通过 |
| `deepseek-flash`，Messages V5，同候选 | `BudgetExhausted` | 19 | 127,793 | 用满 24 次工具，公共文档未修改 |

一次同模型配对中，显式 Profile 把已知 token 减少约 37%，两次耗时约 25 秒。
这组结果适用于该任务和各自的配置。保留显式选择。 [实跑回执](evidence/0018-semver-runs.json) ·
[显式 Profile 补丁](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0018-openai-source-context/evidence/openai-sol.diff) · [默认配置补丁](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0018-openai-source-context/evidence/openai-sol-baseline.diff)

在 `gpt-5.4-mini` 留下部分解析修改后，从同一 Task 续跑。
DeepSeek Messages 修改了两个文件，但本次 Run 的行为测试未通过，耗尽预算。
再次显式切到 `gpt-6.2-sol` 后，模型修正解析并通过两个 CLI 验收项和仓库外的三项测试。
两次 `resumed_from` 逐项连回上次 Run，最终快照关联行为和文档证据。 [交接回执](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0018-openai-source-context/evidence/semver-cross-model-resume.json)

以同一候选和 `gpt-6.2-sol` 显式 Profile 复跑三项固定任务，全部通过独立验收。
写后中断恢复使用 `edit_file`，实际写入一次、对账一次，恢复后通过独立验收。
同候选的 DeepSeek Flash Messages V5 也通过三项固定任务。
[OpenAI 固定任务和写后恢复](evidence/0018-openai-cli-and-recovery.json) · [DeepSeek 固定任务](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0018-openai-source-context/evidence/deepseek-cli.json)

macOS Rust 1.95 格式和 Clippy 通过，macOS 1.95、macOS 1.89、Linux aarch64 1.89
各通过 77 个 Rust 测试。macOS 与 Linux 优化构建均通过 20 个 Fake 用例，4 次故障均恢复。
Linux 同一构建还通过 3 个 Responses 和 8 个前缀回环场景。 [平台回执](evidence/0018-platform-verification.json)

使用仓库的固定验收器复跑 OpenAI 显式 Profile 时，传入已缓存的发行包，并为每次运行指定一处全新的输出目录。

```sh
cargo build -p jiguang-cli --release --locked --offline
python3 evals/rust_project.py --binary target/release/jiguang \
  --archive /path/to/semver-1.0.28.crate --out /tmp/jiguang-semver-openai \
  --provider openai --protocol responses --model gpt-6.2-sol \
  --profile openai-responses-v1 --documentation-criterion
```
