# 目录结构

**状态**　当前 workspace 有 13 个 crate。默认构建 `jiguang-cli`，全量构建包含兼容的 `baize` 二进制。

| 边界 | Crate |
| --- | --- |
| 项目事实与复验 | jiguang-project |
| 用户入口和内置引擎 | jiguang-cli、jiguang-core、jiguang-platform |
| 原生工作台 | baize-cli、baize-tui、baize-daemon |
| 原生执行与状态 | baize-adapters、baize-acp、baize-config、baize-core、baize-storage、baize-workspace |

并入的白泽模块保留 Rust 2021 和 MIT，使用同一份 Cargo.lock。项目实现与权限见 [工作台](project-workbench.md)。

根 `Cargo.toml` 定义 workspace。核心、平台和 CLI 各有独立 package。以下目录展示首阶段的代码、开发任务和评估入口。

## 当前目录结构

```text
jiguang/
├── .jiguang/project.json               # 登记前供人审阅的项目行为样例
├── LICENSE-Baize
├── Cargo.toml
├── Cargo.lock
├── AGENTS.md
├── README.md
├── LICENSE
├── .gitignore
├── docs/
│   ├── vision.md
│   ├── repository-layout.md
│   ├── desktop-review.md
│   ├── technical-stack.md
│   ├── architecture.md
│   ├── ai-client-architecture.md
│   ├── p0-1-model-interface.md
│   ├── model-support.md
│   ├── assets/jiguang-p0-1-architecture.png
│   └── tasks/
│       ├── README.md                    # 任务索引与主题导航
│       ├── current-status.md             # 当前结果与未解决问题
│       ├── _template/README.md
│       └── <主题或独立交付目录>/README.md
├── crates/
│   ├── baize-*/                         # 九个原生工作台 crate
│   ├── jiguang-project/
│   │   └── src/
│   │       ├── knowledge/               # Rust 定义、调用关系和候选测试
│   │       ├── knowledge.rs             # 本地缓存、文档线索和冲突提示
│   │       ├── engine.rs                # 工作台授权和任务交接
│   │       ├── catalog.rs               # 已登记需求、决策与依赖
│   │       ├── report.rs                # 快照、比较和审阅
│   │       ├── store.rs                 # 项目库
│   │       └── verify.rs                # 本地复验、恢复和回执回填
│   ├── jiguang-core/
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── task.rs
│   │   │   ├── run.rs
│   │   │   ├── event.rs
│   │   │   ├── ports.rs
│   │   │   ├── model.rs
│   │   │   ├── context.rs
│   │   │   └── completion.rs
│   │   └── tests/
│   │       └── completion_flow.rs
│   ├── jiguang-platform/
│   │   ├── Cargo.toml
│   │   ├── migrations/001_events.sql
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── providers.rs
│   │   │   ├── providers/
│   │   │   │   ├── fake.rs
│   │   │   │   └── responses.rs
│   │   │   ├── storage.rs
│   │   │   ├── storage/
│   │   │   │   ├── sqlite.rs
│   │   │   │   └── artifacts.rs
│   │   │   ├── workspace.rs
│   │   │   ├── tools.rs
│   │   │   └── tools/
│   │   │       ├── files.rs
│   │   │       └── command.rs
│   │   └── tests/
│   │       └── fixtures/
│   ├── jiguang-cli/
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── main.rs
│   │   │   ├── commands.rs
│   │   │   └── render.rs
│   │   └── tests/
│   │       ├── responses_demo.rs
│   │       └── smoke.rs
│   └── jiguang-gui/
│       └── README.md
├── evals/
│   ├── README.md
│   ├── run.py
│   └── tasks/cases.py
└── history/                         # 本机交互文件，Git 忽略
```

[Agent 文件交接](desktop-review.md)在 `history/<任务 ID>/<轮次>/` 中生成输入和接收回复。交互结束后清理当轮文件。

## 依赖方向

```text
jiguang-cli ──► jiguang-platform ──► jiguang-core
      └───────────────────────────► jiguang-core
```

| crate | 职责 | 边界 |
| --- | --- | --- |
| `jiguang-core` | 领域类型、任务状态机、事件、核心接口、循环推进、上下文和完成判定 | 通过接口获取工具、模型、时间、工作区和持久化能力 |
| `jiguang-platform` | 原生模型协议、SQLite、产物存储、Git 工作区、文件及命令工具 | 把外部失败映射为核心可识别的结果；向核心报告副作用和证据 |
| `jiguang-cli` | `jiguang` 二进制、参数与配置、依赖装配、进度渲染 | 命令委托核心推进任务，通过结构化结果决定输出和退出状态 |

数据库迁移跟随平台存储实现，集成夹具归其测试使用。核心测试用脚本化模型验证运行结果。CLI 端到端测试使用临时 Git 仓库和脚本化模型。评估任务独立于生产代码，记录输入、初始版本、运行预算和评估方法。保留集和外部验证器留在 agent 无法读取的评估环境。任务事件、产物、鉴权配置归本地应用数据目录，工作区中只有用户授权的变更。

[原生 GUI](../crates/jiguang-gui/README.md) 复用核心和平台，与 CLI 平级。桌面开发开始时将其登记为 workspace 成员。

## P0-1 目录规划

首阶段沿用 `jiguang-core`、`jiguang-platform` 和 `jiguang-cli`。六层框图按功能划分职责，先用现有 crate 内的模块落实。下图列出首阶段涉及的路径，标为「拟新增」的文件在对应任务中创建。 [六层框图与阶段验收](ai-client-architecture.md#1-功能模块分层图)

```text
jiguang/
├── crates/
│   ├── jiguang-core/
│   │   ├── src/
│   │   │   ├── task.rs                   # 任务版本、约束和验收项
│   │   │   ├── model.rs                  # PromptItem、ModelRequest、ModelAdapter
│   │   │   ├── context.rs                # 选择上下文和裁剪
│   │   │   ├── context/prompt.rs         # 拟新增：显式组装有序 Prompt 列表
│   │   │   ├── run.rs                    # run_task 主循环与预算
│   │   │   ├── run/recovery.rs           # 拟新增：对账与恢复首轮前置条件
│   │   │   ├── completion.rs             # 验收证据、完成判定和缺项
│   │   │   ├── event.rs                  # 事件、存储接口与 Ledger 重放
│   │   │   └── ports.rs                  # 工具契约与执行接口
│   │   └── tests/completion_flow.rs
│   ├── jiguang-platform/
│   │   ├── src/
│   │   │   ├── providers/
│   │   │   │   ├── fake.rs               # 脚本化回复与故障注入
│   │   │   │   ├── responses.rs          # OpenAI / DeepSeek 共用直连入口
│   │   │   │   └── responses/
│   │   │   │       ├── request.rs        # 拟新增：协议编码和工具结果回填
│   │   │   │       └── stream.rs         # 拟新增：流式解码和完整终止校验
│   │   │   ├── workspace.rs             # 基线、快照与工作区锁
│   │   │   ├── tools/                   # 文件、命令、验证和本地对账
│   │   │   └── storage/                 # SQLite 和产物存储
│   │   ├── migrations/
│   │   └── tests/model_contract.rs      # 拟新增：三条模型路径的共用契约用例
│   ├── jiguang-cli/
│   │   ├── src/
│   │   │   ├── main.rs                  # 参数解析和退出码
│   │   │   ├── commands.rs              # run / resume / status / demo
│   │   │   ├── assembly.rs              # 拟新增：选择连接、模型和客户端并装配
│   │   │   └── render.rs                # 进度、终局及验收缺项
│   │   └── tests/                       # CLI 端到端验收
│   └── jiguang-gui/README.md             # 后续原生 GUI，与 CLI 平级
├── docs/
│   ├── assets/                          # 架构图
│   └── tasks/README.md                  # 按独立交付登记，按主题汇总
└── evals/                               # 固定任务和独立验收器
```

`context.rs` 和 `run.rs` 分别声明同名目录下的子模块。`run_task` 继续作为可走读的主入口，依次调用请求组装、模型、工具、结果回填与验收。平台适配器将吉光请求编码为厂商协议。CLI 装配模块选择具体客户端，核心负责推进状态和判定结果。

### 实施顺序与验收

| 顺序 | 模块调整 | 验收 |
| --- | --- | --- |
| 1 | 显式请求与适配器契约。核心组装有序 Prompt，Responses 实现按请求和流式响应拆分，CLI 提取装配。 | Fake、OpenAI 和 DeepSeek 共用语义契约用例。验证裁剪后必需项仍在、工具调用与结果成对、模型回合完整终止。直连的确定性检查使用本地 HTTP 夹具。 |
| 2 | 恢复后首轮请求。核心协调对账，平台提供工作区事实并编码工具结果。 | 模拟文件已写入而结果尚未提交。确认结果后，用原 `call_id` 补齐工具结果，验证恢复后第一条 HTTP 请求和写入次数。证据不足时保留待处理状态。P0-1 使用无需额外厂商推理态回放的模型配置。 |
| 3 | 与任务目标相关的验收。复用完成判定和离线评估目录。 | 覆盖仓库测试原本全绿、模型提前结束、目标行为仍未实现的场景。缺少能验证目标行为的证据时，报告验收缺项。 |

## P1 和后续拆包

- **P1 可选 SDK。** `genai` 通过共用契约并确认采用后，增加 `jiguang-client-genai`。该 crate 依赖 `jiguang-core`，由装配入口通过可选 Cargo feature 接入。直连版使用现有平台实现，分别核验两个构建产物的实际依赖图。 [客户端替换与构建发布](ai-client-architecture.md#4-常规替换与供应链处置)
- **后续原生 GUI。** 实现 `jiguang-gui` 时，从 CLI 的 `assembly.rs` 提取共享 `jiguang-app`。CLI 和 GUI 作为平级入口，共享应用装配、任务运行和事件查询。模型 IPC 在独立进程隔离方案确定后单独安排。

[技术架构](architecture.md) · [开发任务索引](tasks/README.md)
