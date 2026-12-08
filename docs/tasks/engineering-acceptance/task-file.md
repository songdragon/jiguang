# JG-0293 CLI 任务文件与可复用验收合同

[任务索引](../README.md) · [H3 结构验收](README.md#工程验收合同) · [Clippy 验收](README.md#工程验收合同)

## 背景与验收

长任务的构建、行为、质量和结构义务需要随目标一起送进运行时，否则局部改动可能在部分检查通过后结案。原 CLI 可逐条通过 `--accept` 登记，长清单需要重复拼装 shell 参数。任务文件让用户检查并复用完整合同。

- [x] `run --task-file` 登记目标、约束和验收，完成门要求全部检查通过。
- [x] `resume` 从账本继续，文件在启动后的改变通过显式 `revise --task-file` 进入新版本。
- [x] 修订更新合同并使旧证明过期，文件无法增加额外命令授权。无效文件在写入任务事件前被拒绝。
- [x] 兼容原内联 CLI 并通过工作区与离线回归。

## 边界

任务文件路径相对于调用 CLI 的当前目录。JSON 内容必须包含 `goal` 和至少一条 `acceptance_criteria`，`constraints` 可省略。验收项沿用 `--accept` 的字段、精确 argv、命名测试和 `after_write` 规则。顶层与验收项的未知字段报错，重复 ID 沿用账本校验。

`--task-file` 和内联的目标、约束及验收输入是两种完整合同入口。修订时文件替换三项内容，省略约束表示清空。任务 ID、任务历史、运行配置及原先明确授予的命令继续由账本管理，模型、预算和额外授权使用既有 CLI 参数。

## 任务文件示例

将文件保存为 `task.json`。示例中的结构测试名称应对应项目已经提供的命名用例。

```json
{
  "goal": "把 src/report.rs 的仓库准备工作提取到 src/report/repository.rs。",
  "constraints": ["保留公开接口、输出和已有测试。"],
  "acceptance_criteria": [
    {
      "id": "build",
      "requirement": "整个工作区编译通过。",
      "argv": ["cargo", "check", "--workspace", "--locked"]
    },
    {
      "id": "behavior",
      "requirement": "整个工作区的测试通过。",
      "argv": ["cargo", "test", "--workspace", "--locked"]
    },
    {
      "id": "strict-clippy",
      "requirement": "整个工作区通过严格 Clippy。",
      "argv": ["cargo", "clippy", "--workspace", "--all-targets", "--locked", "--", "-D", "warnings"]
    },
    {
      "id": "structure",
      "requirement": "报表只通过私有仓库模块准备仓库。",
      "kind": {"cargo_test": {"name": "report_uses_private_repository_module"}},
      "argv": ["cargo", "test", "--locked", "--test", "architecture", "--", "report_uses_private_repository_module", "--exact"]
    }
  ]
}
```

```sh
jiguang run --task-file task.json --model "$JIGUANG_MODEL"
jiguang revise TASK_ID --task-file task.json
jiguang resume TASK_ID
```

## 验证结果

本机 Rust 重构通过正式 CLI 读取文件，登记四项检查。真实的命名结构测试先返回 101，提取模块后同名用例返回 0。保留行为的命名测试、构建、严格 Clippy 和结构回执随后均绑定同一最终快照。模型动作用本地脚本提供。

运行途中损坏原文件的对照继续沿用账本合同。无效修订保留原版本，显式有效修订会替换合同并要求复验同 ID 的检查。另验证了未知字段、空清单、重复 ID、空命令及内联冲突输入的拒绝。

工作区 451 项 Rust 测试通过、2 项跳过，格式与严格 Clippy 通过。CLI 离线题 20/20，四次中断全部恢复。真实模型请求为 0。 [实际验收证据](evidence/0293-local-verification.json)
