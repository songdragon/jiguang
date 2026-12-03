# JG-0096 从授权范围内继续探索并定向修复编译错误

[任务索引](../README.md) · [上一轮官方回执](../JG-0095-regression-recheck-and-source/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

上一轮 Flash 看到通用 `run_command` 后调用了未经授权的 `rg`。本题的唯一外部命令授权是对登记回归文件做 Rustfmt 收尾。GPT 在写入生产代码后自动复检，发现未定义的函数，后续全量请求仍耗尽预算。

- [x] 用 Messages 夹具重现越出授权范围的命令提议，确认吉光给出可执行的内置工具路径并继续到通过验证。
- [x] 用真实 `rustc` 和 Responses 夹具重现 E0425，确认吉光能读取确切文件片段、接收一个版本绑定的修复、重跑原检查并继续回归交付。
- [x] 在同一封存构建上按原题、原 Git 树、权限和同一独立评分各复验一次，记录实际结果与累计额度。

## 实现

`deepseek-flash-messages-v12` 检查当前 Run 的全部命令授权。如果所有授权均为已配置收尾中登记路径的单文件 Rustfmt，供应商请求只展示内置工具。模型仍发出通用命令提议时，循环按已有的有限输出重试处理，请模型改用 `search`、`list_files`、`read_file` 或登记的 `verify`。常规外部命令权限与收尾格式化仍按精确 argv 核对。

`openai-responses-v4` 复用 V3 的提前复检。仅当最近且与当前快照一致的已登记失败给出一个相对 Rust 路径的 E0425 缺失函数、该路径确已在当前 Run 改动，且剩余工具槽位足够时，循环进入窄请求。先读取诊断行附近一段源码，保留原版本号与确切文本。一次回复只允许替换这一个文件里观测到的一段源码。成功写入后自动执行原失败检查，再回到常规任务和回归交付路径。已有的不确定恢复和签名前缀继续由原机制处理。格式、权限、完整验收及最终快照绑定沿用仓库原有规则。

## 本地验收

Messages 夹具发送未开放的外部命令，校验吉光引导模型改用内置发现，随后写入登记文件并验证通过。Responses 夹具在同一 Run 中完整执行初始失败、生产写入、E0425、定向源码读取、修复、复验、创建回归和最终检查。定向诊断单元测试另外覆盖路径越界、无确认写入和多编译错误。

## 官方同构建复验

沿用原题的 64,000 token 与 32,000 字节上限，复用保存的桌面成绩。两个官方样本合计 **114,983 token**，均未通过独立评分。

| 原题 | 实际用量 | 结果 |
| --- | ---: | --- |
| DeepSeek Flash · 事件分页 | 60,331 token，9 请求 | 通过授权卡点，完成内置搜索和读取。仍在首写前耗尽预算。精确重建 9 份请求，12 次读取中有 5 次是补回当前请求缺失的已读源码。 |
| GPT‑6.2 Sol · 长行搜索 | 54,652 token，11 请求 | 已写入，行为复检得到 E0425，吉光读取了目标文件。剩余 9,348 token，输入预留 9,241，编辑最低需要 1,024，定向请求在发送前被拒绝。 |

[候选封存清单](evidence/official-manifest.json) · [Flash 回执](evidence/deepseek-events/receipt.json) · [Flash 精确回放](evidence/deepseek-events/prewrite-wire.json) · [GPT 回执](evidence/openai-search/receipt.json) · [GPT 补丁](evidence/openai-search/candidate.diff)

## GPT 编译续作的预算复算

同一 Run 的前六份模型请求可以逐字节重建。终局定向请求的非 ASCII 字节占比为 19.7%，上述普通请求的最大值为 15.0%，超过常规校准的容差。提交版本在已计量官方 GPT 的定向编译请求上仍要求至少三份可比大小的历史用量，同时逐个对非 ASCII 字节额外预留一个 token。常规估算、未知供应商以及实耗超额度时的停止策略沿用原逻辑。这类定向请求使用普通请求的回执作估算依据，避免修改后续普通请求的估计分布。

用相同剩余额度和历史证据重建，旧预检结果逐项吻合。新预留为 **4,794 输入 + 4,554 输出 token**，可以发出该定向编辑请求。这项预算变化发生在封存复验之后，使用本次保存的精确请求做离线验证。 [GPT 终局预算复算](evidence/openai-search/compiler-budget.json)

复现时在隔离检出应用 [JG-0092 回放夹具](../JG-0092-receipt-calibration/evidence/trace-calibration.diff) 和[本任务回放片段](evidence/replay-compiler-budget.diff)，构建平台的 `trace_request_visibility` 和 `trace_compiler_budget` 示例。先用前者生成当次官方账本首写前的请求，再把其目录、原账本及工作区 `AGENTS.md` 交给后者。仓库保存统计和失败证据。

## 验证

格式、严格 Clippy、160 项 Rust 测试、20 项离线任务、4 项写后恢复及 8 项签名前缀夹具通过。下一步用离线证据约束 Flash 首写阶段的单轮探索。GPT 已有可发送的定向请求，最终修复和回归仍需真实运行确认。
