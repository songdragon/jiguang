# 吉光与最小 agent loop 的配对评估

配对评估比较同一模型下两套循环。题目和裁判按 [JG-0222](../../docs/tasks/engineering-acceptance/frozen-pair-method.md) 管理。首次运行使用本地 Fake 脚本，观察完整的编排、交付与评分链。

## 题目和冻结输入

[cases.json](cases.json) 保存作品范围、原始 Git commit/tree、共同预算和配对顺序种子。[frozen.json](frozen.json) 保存题面、Cargo.lock、参考补丁、Fake 动作、裁判代码与实际运行环境的校验值。初始树通过 `git archive` 进入新的 Git 仓库，固定的合成提交使配对双方的 HEAD 一致，也隔离原仓库的未来提交、分支、远程和本机配置。

六道题从吉光和 Baize 实际源码构造。题目按缺陷、功能和重构各两道分层，采用真实代码与独立补丁验收。这批是本地保留集，没有计入任何一个公开标准集的分数。[标准集调研](../../docs/standard-software-development-benchmarks.md)

隐藏验收和参考补丁存于本机忽略目录 `.private-v1`。将其和运行报告复制到私有存储时保留冻结清单。工作仓库只有被冻结的源代码。离线 Fake 的同一动作脚本由运行器在外部为两臂分别准备。将来真实模型的调用不携带该脚本、隐藏评分代码、另一个臂的轨迹或题解。

## 本地离线运行

需要当前冻结的 macOS 与工具链、这两个 Git 仓库、已缓存的 Cargo 依赖，以及完整的私有裁判包。CLI、公开验收与独立评分子进程使用 macOS 沙箱，评分侧原有测试允许本地回环以运行协议夹具，外网连接一律禁止。Agent 进程额外禁止读取私有裁判目录。本地运行器只连接 Fake provider。

```sh
cargo build --locked --offline -p jiguang-cli
python3 evals/paired/run.py \
  --binary target/debug/jiguang \
  --jiguang-repo . \
  --baize-repo /path/to/baize \
  --private evals/paired/.private-v1 \
  --cache /tmp/jiguang-paired-cache \
  --out /tmp/jiguang-paired-run
```

指定尚不存在的输出目录，使用 `--case` 选择单题。报告包含每题程序状态、模型和工具调用数、补丁哈希，以及独立评分。每次评分用一份新源树应用候选补丁。构建与测试目标目录保留为依赖缓存，运行与评分的源码树相互独立。

`jiguang run --minimal-loop` 切换到最小循环，只支持一次全新的 Run。它追加原生调用批次和工具结果，达到输入上限时停止。`Completed` 表示模型提出结束，独立验收仍可能失败。普通吉光一臂显式启用 `--review-before-completion`，仅登记公开的编译检查；两组的最终评分均由外部裁判判定。

## 独立评分

裁判先核对候选补丁能应用且只改允许的普通文件，再运行原有测试、格式、Clippy、隐藏行为用例与适用的重构结构检查。保留原始树这一反例。修复和功能题应让它无法通过隐藏行为，重构题应保留原行为但不满足提取后的结构。运行中的 `verify` 命令只给双方提供公开反馈。评分结果与 Run 的终态分别记录。

## 真实模型配置

同模型两组各用一个完全相同的模型绑定、推理模式和累计上限。候选配置来自已有录制的运行账本。

| 模型 ID | 协议与端点 | 推理设置 | 凭证变量 |
| --- | --- | --- | --- |
| `gpt-6.2-sol` | OpenAI Responses `https://api.openai.com/v1/responses` | 使用相同 Responses 默认设置 | `OPENAI_API_KEY` |
| `deepseek-flash` | DeepSeek Messages `https://api.deepseek.com/anthropic/v1/messages` | 两组显式使用 `disabled` | `DEEPSEEK_API_KEY` |
| `glm-5.4` | 智谱兼容 Messages `https://open.bigmodel.cn/api/anthropic/v1/messages` | 两组显式使用 `disabled` | `GLM_API_KEY` |

真实模型执行须等待确认。当前记录的实际环境是冻结的 macOS 禁网沙箱，Linux 镜像复现尚待验证。
