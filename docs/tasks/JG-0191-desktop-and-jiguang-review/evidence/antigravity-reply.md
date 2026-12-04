Analyzed README.md:L1-37
Analyzed README.md:L1-28
Analyzed delivery.rs:L1-562
Analyzed request.rs:L1-800
Analyzed diagnostic_repair.rs:L1-800
Analyzed diagnostic_repair.rs:L801-1600
Analyzed openai-events.jsonl:L1-13
Analyzed flash-remaining-events.jsonl:L1-22
Analyzed request.rs:L801-1600
Analyzed assertion.rs:L1-450
Analyzed run.rs:L750-1200
Analyzed replay.json:L1-800
Analyzed replay.json:L1-525
Analyzed assertion.rs:L451-650
Analyzed run.rs:L1190-1360
Analyzed replay.json:L801-884
Analyzed assertion.rs:L651-800
Analyzed glm-events.jsonl:L1-22
Analyzed in_run.rs:L1-320
Analyzed context.rs:L1-800
Analyzed context.rs:L1050-1300
Analyzed diagnostic_repair.rs:L350-420
Analyzed diagnostic_repair.rs:L1220-1265
Analyzed diagnostic_repair.rs:L1350-1460
Analyzed run.rs:L815-860
Analyzed run.rs:L1275-1320
Analyzed delivery.rs:L150-215
Analyzed run.rs:L1170-1275
Analyzed request.rs:L380-460
Analyzed delivery.rs:L470-562
Analyzed README.md:L1-37
Analyzed README.md:L1-28
Analyzed flash-remaining-events.jsonl:L1-22
Analyzed openai-events.jsonl:L1-13
Analyzed delivery.rs:L1-30

**1. 实际证据与未知事实**
[openai-events.jsonl](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/docs/tasks/JG-0190-regression-repair-reservations/evidence/openai-events.jsonl#L4-L12) 表明 GPT 先搜同目录 `--fake-script` 命中 12 处，次轮 38 输出 token 被 [diagnostic_repair.rs](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run/diagnostic_repair.rs#L1366-L1371) 转入 L1441 拒单；[flash-remaining-events.jsonl](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/docs/tasks/JG-0189-frozen-search-rerun/evidence/flash-remaining-events.jsonl#L3-L22) 表明 Flash 用 3,839 token 落盘实现、余 3,062 待补说明与回归。因 [run.rs](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run.rs#L838-L846) 未存拒单元数据，仍未知 GPT 次轮是缺界/超 72 行兄弟 `read_file`、越界读还是其他工具。

**2. 建议改动**
统一收口 [run.rs](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run.rs#L1240-L1266) `validate_reply`、[diagnostic_repair.rs](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run/diagnostic_repair.rs#L1231-L1252) `sibling_inspection` 与 [delivery.rs](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run/delivery.rs#L158-L205) `selected_read`：
- 拒单时在 `ModelFinished` 与重试反馈附精简摘要（工具名/路径/行段，不存正文），消除盲区并给模型纠偏依据；
- 对允许范围内的 `read_file`（同目录兄弟 `.rs` 或任务命名文件）若缺省或超 72/96 行，自动裁剪为有界窗口执行，越界则报具体读错误而非一律误报 `Use edit_file...`（同惠 GPT 修复与 Flash 补读）。

**3. 版本、边界与补读保护**
`edit_file` 仍严查 `path` 与 `version_id`/SHA-256；补读仍限工作区相对路径、同目录兄弟 `.rs`（≤2 次）或任务命名文件；裁剪后清空 `provider_call` 与 `assistant_replay`（同 [run.rs](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run.rs#L1291-L1302)）保回放与签名一致。

**4. 失败快照与独立验收**
用 [openai-events.jsonl](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/docs/tasks/JG-0190-regression-repair-reservations/evidence/openai-events.jsonl)（seq 80–82 回放缺界/宽窗兄弟读裁剪与越界留痕）、[glm-events.jsonl](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/docs/tasks/JG-0190-regression-repair-reservations/evidence/glm-events.jsonl) 及 [JG-0189](file:///Users/songdragon/projects/dragon/agents/coding/jiguang/docs/tasks/JG-0189-frozen-search-rerun/evidence/replay.json) `flash-remaining-events.jsonl`/`replay.json` 做离线回放对照；独立验收跑 `cargo fmt --check`、严格 Clippy、锁定 workspace 单测、20 Fake（4 恢复）及 8 签名前缀场景。