<!-- jiguang:include docs/code-design.md -->

# AGENTS.md

## 项目边界

吉光是项目级软件工程工作台。先看[项目工作台](docs/project-workbench.md)。
`jiguang-project` 管理需求、决策、影响与检查记录，`baize-*` 提供原生会话、TUI、守护进程及交接。
原生工作台状态以 daemon 为准，UI 不直连执行器。项目检查只能由显式登记的命令产生，禁止从模型文本推断通过。
`jiguang-core` 维护领域模型、接口和运行规则，
`jiguang-platform` 实现模型协议、工作区工具和存储，`jiguang-cli` 负责装配和输出。
后续原生 GUI 与 CLI 平级，复用核心和平台。

按需阅读 [技术架构](docs/architecture.md) 和 [目录结构](docs/repository-layout.md)。

编写、重构或 review Rust 代码前，阅读并遵循[代码设计与评审约定](docs/code-design.md)。
提取单个分支的计算时，优先复用现有类型和原模块内的私有函数。

## 开发任务管理

- 从 [任务索引](docs/tasks/README.md) 进入当前状态和主题文档。接手时先读任务目标、关键决定和最终验收，再查实现。
- 按 [模板](docs/tasks/_template/README.md) 为可独立验收的交付建立 `docs/tasks/JG-NNNN-<slug>/`。同一目标内的排查、修复、预检与复验只更新原任务。
- 记录实际验证、最终结果、未解决的问题和复现入口。保留与结论直接相关的证据，尤其是独立评分、真实用量、外部基准和评估仍需读取的输入。
- 原始请求、重复跑次及中间日志使用本机临时评估目录。更新任务或主题的验收结果时，把已被替代的摘要合入主记录。

## Agent 文件交接

与 Antigravity、ZCode 等 agent 交接提示词、材料和回复时，在当前项目根目录的 `history/` 用文件收发。
桌面应用只收发交接指令和文件路径，禁止通过文本编辑器或剪贴板搬运正文。`history/` 由 Git 忽略，
交接结束后清理本轮文件。按[文件交接约定](docs/desktop-review.md)执行。

## 验证

- 吉光运行中的验证入口是调用方登记的验收。直接调用内置工具 `verify`，参数为
  `{"criterion_id":"登记的 ID"}`。`run_command` 用于已授权的外部程序。
- Rust 改动的交付检查包括 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --locked`
  和 `cargo test --workspace --locked`。调用方可统一执行；吉光在交付中列出登记或授权范围外的检查。
- 涉及循环、验收或恢复行为时，运行对应 demo 或 [离线评估](evals/README.md)。
  回归验证使用 Fake Provider 与临时 Git 仓库。
- 文档改动检查链接、任务状态与当前实现的对应关系。
