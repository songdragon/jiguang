# JG-0086 在同一 Run 完成已授权的单文件格式收尾

[任务索引](../README.md) · [原始 GPT 补丁与格式步骤](../JG-0085-followup-repair-budget/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

上轮 GPT 修复了 Fake 脚本。原独立结果只缺 Rustfmt，剩余模型额度无法承载普通请求。另开 Fake Run 明确授权格式化并重验能获得完整评分。应将这一步纳入原 Run，保留精确授权、工作区快照、工具和超时额度。

- [x] `run` 和 `resume` 显式启用 `--format-on-closeout CHECK_ID` 后，只允许为刚完成的定向编辑取得能精确匹配该文件的用户授权 Rustfmt 命令。
- [x] 只有登记的格式检查在当前快照确实失败，其他检查均通过且工具额度能覆盖命令与全量重验时，才执行一次格式化。没有授权、目标不符或其他验收失败时沿用普通流程。
- [x] 只使用格式化后同一快照的全部验收证据结案。HTTP 测试核对最后一个模型 token 用完后仍可执行已授权格式化。
- [x] 用冻结 GPT 检查点做同一 Run 的真实官方验证，比较原始独立评分和总用量。
- [ ] 从两道原题起点分别验证两款主要模型的完整开发与验收，比较桌面基准。

## 使用和边界

```sh
jiguang resume --format-on-closeout format \
  --allow-command '["rustfmt","--edition","2024","--config","skip_children=true","crates/jiguang-cli/tests/event_pages.rs"]'
```

`format` 是调用方登记的检查 ID。授权数组指定一个 workspace 内 Rust 源文件，且要求 `skip_children=true`。已有授权工具照常执行命令，格式化或复验错误时保留实际观察，不结案。格式化后逐个重跑原检查，再用当前快照评价任务。Run 结束时再核对快照和证据，避免把结案前的外部工作区变化算作通过。选项只用于当前 Run。中断后的命令按正常命令对账处理，自动连续运行不会继承本次选项。

## GPT 官方同一 Run 复验

在功能提交 `16383b7` 的独立构建应用 [JG-0085 的紧凑请求预留校准](../JG-0085-followup-repair-budget/evidence/calibrated-reservation.diff)，沿用实际剩余额度 **7,451 token**、原冻结补丁、登记检查和退出码评分。使用 `replay_failure.py --official --fake-contract --format-closeout`。主线不包含估算实验。

| 阶段 | 结果 |
| --- | --- |
| 官方模型请求 | 一次，7,962 字节，预留输入 6,417、输出 1,034。实际输入 1,923、输出 215，合计 **2,138 token**。 |
| 首次检查 | GPT 写入正确的 Fake `ToolCall`，新增回归已经通过，登记格式检查单独失败。 |
| 同一 Run 本地收尾 | 一次精确授权的单文件 Rustfmt，随后重跑全部五项登记检查。全部证据的前后快照与最终快照一致。 |
| 结案与独立验收 | 一个官方 Run 记录 `completed`，无后续模型请求。独立评分的公开行为、保留行为、编译、格式、严格质量和新增回归全部通过。 |

旧构建在同一检查点完成行为修复后停在格式，依赖另开脚本 Run。当前复验把修复、格式、重验和结案纳入同一官方 Run。此结果覆盖事件分页的固定写后检查点，完整原题起点与搜索题仍需独立验证。 [官方账本与独立评分](evidence/openai-official-result.json) · [原始最终补丁](evidence/openai-completed.diff)

## DeepSeek Flash 跟进

对原冻结测试另加只读的诊断包装器。它用同一构建的 CLI 在独立临时仓库运行 Fake，确认 stdout 不含 `Run:`、stderr 有两个运行记录、`status --events` 持久化序列也包含两个 Run。原回归的退出码与独立评分保持各自语义。离线 HTTP 抓取的 9,339 字节请求包含实际记录和可编辑的错误源码。回环使用独立估算，将相同字节数代入官方 Flash Messages 预留得 4,798 输入 token，请求及 768 最低输出可进入 5,964 上限。 [Flash 诊断包装器](evidence/verify_flash_fixture.py) · [回环回执](evidence/flash-wire.json)

用未调整预留估算的 `16383b7` 构建调用 DeepSeek Flash 官方接口，保持原来的 **5,964 token** Run 上限。首轮请求 9,345 字节，预留输入 4,801、输出 1,163，实际输入 2,591、输出 138，合计 **2,729 token**。模型请求用相同字符串替换文件首行注释。工具返回 `Ok` 与 `Updated`，文件哈希和独立评分的补丁哈希均未改变。吉光没有执行登记验证，尝试下一轮前要求 4,801 输入及至少 768 输出，超过剩余 3,235，因此在本地结算 `budget_exhausted`。独立评分通过公开行为、保留行为、编译，格式、严格质量及新增回归仍失败。 [Flash 官方账本与独立评分](evidence/flash-official-result.json) · [未变化的冻结补丁](../JG-0077-delivery-tool-budget/evidence/deepseek-events.diff)

此处有两个可独立复现的问题。编辑请求没有改变文件时，工具仍报告更新成功。Run 又按完整定向上下文估算下一次请求，没有为紧凑纠正留下空间。Flash 端点没有返回上下文超限错误；停止发生在吉光的 Run 预飞。应先让编辑工具明确回报无变化并保留文件版本，再离线复放失败编辑，验证紧凑纠正请求能否在剩余预算内保留目标行、验收契约和下一步工具。GPT 与 Flash 此轮合计使用 **4,867 token**，冻结桌面基准直接复用，未重新调用桌面代理。

无变化编辑、文件版本和纠正请求的离线复放见 [JG-0087](../JG-0087-unchanged-edits/README.md)。

## 离线验证

- `cargo fmt --all -- --check`、严格 Clippy、`cargo test --workspace --locked --offline` 全部通过，工作区测试共 139 项。
- 固定离线评测 20/20，误报完成 0 次，写后恢复 4/4。使用 Messages 协议及 Anthropic 签名前缀的恢复测试 8/8。
