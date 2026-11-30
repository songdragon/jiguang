# 目录结构

**状态**　首阶段 CLI、核心和平台已实现

根 `Cargo.toml` 定义 workspace。核心、平台和 CLI 各有独立 package。以下目录展示首阶段的代码、开发任务和评估入口。

## 项目结构

```text
jiguang/
├── Cargo.toml
├── Cargo.lock
├── AGENTS.md
├── README.md
├── LICENSE
├── .gitignore
├── docs/
│   ├── vision.md
│   ├── repository-layout.md
│   ├── technical-stack.md
│   ├── architecture.md
│   ├── ai-client-architecture.md
│   ├── p0-1-model-interface.md
│   ├── model-support.md
│   └── tasks/
│       ├── README.md
│       ├── _template/README.md
│       └── JG-NNNN-<slug>/README.md
├── crates/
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
│   │       └── smoke.rs
│   └── jiguang-gui/
│       └── README.md
└── evals/
    ├── README.md
    ├── run.py
    └── tasks/cases.py
```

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

[技术架构](architecture.md) · [开发任务索引](tasks/README.md)
