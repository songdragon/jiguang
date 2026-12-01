# AGENTS.md

## 项目边界

吉光是独立的 Rust coding agent。`jiguang-core` 维护领域模型、接口和运行规则，
`jiguang-platform` 实现模型协议、工作区工具和存储，`jiguang-cli` 负责装配和输出。
后续原生 GUI 与 CLI 平级，复用核心和平台。

按需阅读 [技术架构](docs/architecture.md) 和 [目录结构](docs/repository-layout.md)。

编写、重构或 review Rust 代码前，阅读并遵循[代码设计与评审约定](docs/code-design.md)。
提取单个分支的计算时，优先复用现有类型和原模块内的私有函数。

## 开发任务管理

- 从 [任务索引](docs/tasks/README.md) 按 ID 找到任务目录。接手时先读任务首页的
  背景、验收条件和最近的过程记录，再查看相关实现。
- 每个可独立验收的小任务用一个 `docs/tasks/JG-NNNN-<slug>/` 目录。
  新任务从 [模板目录](docs/tasks/_template/README.md) 创建，并登记到索引。
- 状态、优先级和依赖以索引为准。状态变化时更新索引，保留原目录路径。
- 任务目录的 `README.md` 记录目标、原因、关键取舍和验收结果。较长的过程记录
  可以放在 `process.md`，需要保存的证据可以放在 `evidence/`，由首页链接。
- 实现前确认本次目标和验收条件。遇到改变方案的发现，记录依据、决定和影响。
  新发现的独立问题可另开任务，并在发现它的任务中链接。
- 收尾时记录实际执行的验证和结果，验收通过后更新索引状态。
  有相关代码、提交或后续任务时补上引用。
- 代码走读和 review 按本次请求交付。确定要开发的事项登记到任务索引。

## 验证

- 吉光运行中的验证入口是调用方登记的验收。直接调用内置工具 `verify`，参数为
  `{"criterion_id":"登记的 ID"}`。`run_command` 用于已授权的外部程序。
- Rust 改动的交付检查包括 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked`
  和 `cargo test --workspace --locked`。调用方可统一执行；吉光在交付中列出登记或授权范围外的检查。
- 涉及循环、验收或恢复行为时，运行对应 demo 或 [离线评估](evals/README.md)。
  回归验证使用 Fake Provider 与临时 Git 仓库。
- 文档改动检查链接、任务状态与当前实现的对应关系。
