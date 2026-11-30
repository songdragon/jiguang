# JG-0011 生产候选评估与可复现交付

[任务索引](../README.md) · [设计](../../production-agent-loop.md) · [可行性评估](../../agent-loop-feasibility.md)

## 背景与原因

统一离线、协议回放和真实任务结果，提供可查询的工作区和任务证据。

## 目标与验收

- [x] 用户能在 CLI 退出后追溯证据。真实型号按协议、构建和有效策略登记。
- [ ] 运行生产门槛覆盖的正例、反例和恢复用例，含带独立验收的真实 Rust 项目任务。核验 macOS、Linux、最低 Rust 和锁定构建。
- [x] 基于快照复跑直连优化构建，核对产物摘要、普通和构建期依赖图。在生成的候选二进制上运行验收。

## 过程与取舍

生产候选依据独立验收和支持矩阵判断。保持直连构建可单独复现。

沿用 [JG-0012](../JG-0012-live-loop-acceptance/README.md) 的真实 CLI 入口和回执要求，扩展到固定初始版本的真实 Rust 项目与第二种协议，在候选构建上统一复验。

发布候选从当前工作树快照构建。每个平台用两个独立目录运行锁定、离线的优化构建，并保存逐文件摘要、按 `Cargo.lock` 校验的 registry 归档、依赖图以及最终产物摘要。编译进程使用显式工具链和缓存目录。实际模型运行单独读取所选连接的凭据。 [复跑命令](../../../evals/README.md#直连发布候选构建)

## 验证与结果

macOS arm64 上使用单独的 Rust 1.89.0 临时工具链执行 `cargo +1.89.0 test --workspace --locked --offline`，42 个测试通过。该次构建覆盖 Git 报告及签名回放。候选范围变更后仍需重跑最小工具链与目标系统门槛。 [最低工具链回执](../JG-0008-git-tool-boundary/evidence/verification.json)

固定公开发行包 `semver 1.0.28` 作为真实 Rust 试跑，任务是跨解析模块和公开 API 文档支持小写 `v` 版本前缀。仓库外 Cargo 测试独立核对改动范围和行为。三轮使用同一二进制、初始 Git 树、验证器和 130,000 token 预算，各自复现了基线失败并在编辑前耗尽预算。工作区保持原样，独立修复验收待通过。 [固定发行包](https://docs.rs/crate/semver/1.0.28) · [复跑入口](../../../evals/README.md#固定版本的真实-rust-项目)

| DeepSeek V4 Pro Messages 配置 | 输入字节上限 | 请求数 | 已知 token | 结束依据 |
| --- | ---: | ---: | ---: | --- |
| [启用思考](evidence/semver-thinking-enabled.json) | 110,000 | 12 | 157,006 | token 超额 27,006 |
| [关闭思考](evidence/semver-thinking-disabled.json) | 110,000 | 10 | 133,415 | token 超额 3,415 |
| [关闭思考，缩小上下文](evidence/semver-compact-input.json) | 32,000 | 21 | 123,581 | 用满 24 次工具调用 |

缩小上下文后，模型继续读取解析文件不同范围及重新执行基线验收。改进请求准入、回放成本和任务推进后仍要通过同一套独立 Cargo 测试。 [预算与回放任务](../JG-0013-context-token-budget/README.md)

调整后，Flash 在一个 Run 完成两文件修改并通过独立 Cargo 测试，在同一 Task 的下一 Run 沿用原快照证据完成。随后从初始树重新运行，仅完成解析修改，单次 Run 的整体验收待通过。 [两文件 diff 与测试](../JG-0013-context-token-budget/evidence/flash-after-group-edit.json) · [同 Task 恢复](../JG-0013-context-token-budget/evidence/flash-resumed-closure.json) · [最终复验](../JG-0013-context-token-budget/evidence/flash-calibrated.json)

接入取消后的同一候选二进制在公开 Rust 项目上获得单 Run 通过 1/2。通过的 Run 从原始发行树复现失败，修改限定的两个文件并通过独立 Cargo 验收。另一个 Run 在补齐文档前耗尽预算。 [真实 Rust 逐轮证据](../JG-0013-context-token-budget/evidence/flash-single-run-repeat.json) · [macOS 停止与恢复](../JG-0009-cancellation/README.md)

加入文件版本编号后，候选二进制上的 Flash Messages V2 再次得到 1/2，V3 得到 0/2。V3 的三个合成任务和真实写后恢复通过。单 Run 的公开 Rust 项目稳定性仍待验。 [模型策略对照](../JG-0013-context-token-budget/README.md#文件版本编号候选)

Flash Messages V4 将历史源码按版本和行号去重并保留最新工具批次正文。最终候选的同构建配对试验中，V4 为 2/2，V3 为 0/2。追加一次 V4 复验在编辑前耗尽预算。三个合成任务与真实写后恢复通过，公开 Rust 项目的稳定性继续跟踪。 [源码视图试验](../JG-0013-context-token-budget/README.md#源码视图候选)

后续构建使用 Flash Messages V5 与独立的行为、文档验收项，两次从相同公开 Rust 发行树单 Run 通过。预算不足且已有完整验收的同 Task 恢复也通过，使用一次真实紧凑请求且零工具。 [双验收与紧凑收尾](../JG-0013-context-token-budget/README.md#紧凑收尾)

加入成功新建的版本回执后，Flash Messages V5 在第二个公开 Rust 发行包 `percent-encoding 2.3.2` 单 Run 通过 2/2。两次均从独立基线启动并通过 Cargo 保留用例、Rustdoc 和该项目的 Rust 1.51 编译。Pro Messages V2 在同验收口径下的一轮耗尽预算。吉光当前构建在两套 macOS 编译器上各通过 57 个测试。 [第二个真实 Rust 项目](../JG-0014-cross-project-live-evaluation/README.md)

Rust 1.89 在 macOS 上为 `aarch64-unknown-linux-gnu` 锁定交叉构建，同一 ELF CLI 及七个测试程序随后在本机 Fedora aarch64 虚拟机执行。57 个 Rust 测试、20 个 Fake 评估和七个签名 Messages 恢复夹具全部通过。工作区原子发布、写后恢复、取消和命令超时均在 Linux XFS 临时工作区复验。生产候选仍需完成 OpenAI Responses 和原生 Anthropic Messages 官方验收。 [交叉构建回执](evidence/linux-aarch64-cross-build.json) · [Linux 运行回执](evidence/linux-aarch64-runtime.json)

### 直连优化产物复验

用 Rust 1.89 在 macOS arm64 和 Linux aarch64 分别构建两次。每个平台的两份 `--release --locked --offline` 产物逐字节一致，普通与构建期依赖图一致。回执保存当前工作树构建输入、锁文件、缓存归档、构建脚本、过程宏和二进制摘要。人为修改缓存归档时，脚本在运行 Cargo 前拒绝构建。Linux 产物由 macOS 使用 Zig 0.14.1 交叉构建，在本机 Fedora 虚拟机执行。两平台各通过 20 个 Fake 用例、8 个前缀回环场景和两个 demo。 [候选回执](evidence/direct-release-verification.json) · [macOS 依赖图](evidence/direct-release-macos-dependency-tree.txt) · [Linux 依赖图](evidence/direct-release-linux-dependency-tree.txt)

同一 macOS 优化二进制使用 DeepSeek Flash Messages V5 完成 `percent-encoding 2.3.2` 的一次真实编码，使用 94,571 个已知 token，四项 CLI 验收均绑定最终快照，外部保留用例与 Rust 1.51 编译通过。DeepSeek V4 Pro 官方 Responses 初次通过 2/3。一题已完成修改并通过检查，模型仍请求结束确认，CLI 保留 `NeedsInput`；用同一二进制与初始树复跑后完成。

两次写后中断演练分别在优化构建内切换客户端，以及从早期测试二进制切换到优化产物。两次均从带真实签名块的 DeepSeek V4 Pro Messages 写入转到 DeepSeek Flash Responses，复用同一 Task 和执行 ID，原写入只执行一次、对账一次，独立验收通过。该轮仅覆盖 DeepSeek 官方端点。

### OpenAI 真实 Rust 项目复验

JG-0018 候选在普通 CLI 上使用 OpenAI 官方 `gpt-6.2-sol` 完成 `semver 1.0.28`
的跨文件任务。通用与显式源码 Profile 各从相同初始树通过独立验收。
显式 Profile 的单文件、先失败再修复、跨文件三项固定任务和写后恢复也均通过。
同一真实项目的多 Run 跨模型续跑通过独立检验。当前工作树在 macOS 和 Linux aarch64 的
Rust 1.89 锁定构建上各通过 77 个测试。公开任务的 DeepSeek 单 Run 同构建复验耗尽预算。
Anthropic 官方端点仍待实跑。 [任务与证据](../JG-0018-openai-source-context/README.md#验证与结果)

### 当前直连候选

2026-12-01 在包含 JG-0018 与 JG-0019 的工作树上使用 Rust 1.89。macOS arm64 和 Linux aarch64
各从两个独立目录离线锁定构建。各平台两份优化二进制的 SHA-256 一致，构建及普通依赖图一致，
两平台的构建源码逐文件摘要一致。Linux 在本机 Docker 的 ARM64 Debian 环境执行。
两平台各通过 78 项 Rust 测试、20 个 Fake 用例和 8 个前缀回环。Linux 另通过 3 个 Responses 回环。

用该 macOS 优化产物，OpenAI `gpt-6.2-sol` 在 7 次请求、28,095 token 内完成
`semver 1.0.28` 跨文件任务，独立行为和文档检查通过。DeepSeek Flash 思考模式在第一份
产物写入后中断，用第二份产物恢复，实际写入一次、对账一次，独立验收通过。
Anthropic 原生服务的官方测试仍待账户凭据。 [当前候选回执](evidence/current-direct-candidate.json) ·
[Flash 思考模式任务](../JG-0019-focused-source-budget/README.md)

### 限流恢复候选

JG-0020 通过回环 HTTP 验证 Responses 429 与 Messages 503 的重试等待，覆盖取消、
预算和历史事件兼容。每个平台的两份 Rust 1.89 优化构建依赖图与二进制一致，各通过
83 个 Rust 测试、20 个 Fake 用例及 11 个协议恢复回环。

同一 macOS 候选使用 OpenAI `gpt-6.2-sol` 完成第二个公开 Rust 项目
`percent-encoding 2.3.2`，四项任务验收和独立保留测试、Rustdoc、Rust 1.51 编译通过。
DeepSeek Flash 思考模式的实跑签名恢复也在两份可复现构建之间通过。
[限流和真实候选回执](../JG-0020-http-retry-after/evidence/verification.json)
