# JG-0236 实现与离线验收

[任务首页](scoped-recovery.md) · [评审与取舍](scoped-recovery-review.md)

## 运行时和账本

| 入口 | 实现职责 |
| --- | --- |
| `solution::next_tool` | 最后一步有证据后，从原行为检查及任务登记检查中派发下一项。当前工作区上的失败回执回填给模型，验收条件自己的 `after_write` 继续走其原派发入口 |
| `completion::assessments` | 用同一组最新回执判定完成缺口及收尾动作。根据任务版本、执行规格、验收前后快照、变更事件和通过状态区分待运行、失败及证据失效 |
| 请求组装与 `ModelStarted` | 只补当前未解决的拒绝批次。即使呈现缩减，也从原账本取完整批次。本次准入的工具请求带可选批次引用，原生协议继续使用供应商调用 ID |
| `RecoveryProgress` | 写入工具共用恢复类别，诊断同字段复现或在已见集合之间循环时累积局部停滞。跨操作、方案版本的六次失败纠正上限由任务进展管理，旧账本缺投递引用时不追扣次数 |
| `submit_solution` | 同轮回传可独立判断的问题合同、步骤、证据与修订绑定错误。阶段待验证时保持可继续工作的请求，收尾指导读取原合同和当前失败回执 |

首次拒绝建立纠错对象。收到包含相关批次的请求所对应的拒绝回复后才扣纠错次数。传输故障、取消和缺少批次引用的历史回复无法触发该扣减。相同工具成功能消除当前参数错误，若同一无验证阶段继续拒绝，仍要计入任务级上限。通过新的登记检查或证明新的方案结果后推进计数边界。在恢复路径中，未对账的工具效果优先于新的自动检查。 [拒绝投影](../../../crates/jiguang-core/src/event/tool_projection.rs) · [完成证据](../../../crates/jiguang-core/src/completion.rs)

## 真实 C2 回放改变了原验收假设

第 30 次回复除改写原合同外，还使用了不兼容的 `steps[0].covers`、两条无法作为修订反证的读取，以及三条被第 26 次多文件补丁淘汰的读回执。原实现只能从最近**单文件**编辑读取新版本，多文件写入中的旧来源仍能通过账本校验，到落盘前的复核才返回失败。现在每个确认写入的路径独立推进当前版本，旧来源在受理时即给出精确字段与原锚点位置。磁盘 SHA 复核继续生效。 [当前文件版本](../../../crates/jiguang-core/src/run/change_plan.rs) · [读取回执绑定](../../../crates/jiguang-core/src/run/solution/evidence.rs)

原始 C2 运行业务日志保留，第 26 次验证后和第 29 次拒绝后从两份私有副本启动。由于原独立评分会暂存补丁，副本先还原基线索引，再以工作区指纹匹配原账本。第 30 次模型输出取自校验了 SHA-256 的真实归档，测试请求的用量使用 Fake 回执。修正 Fake 按回填合同和字段诊断更新允许的内容，移除已不被剩余步骤或修订证据引用的旧来源。测试沿用冻结题、隐藏裁判、原检查与命令授权。 回放入口（候选工作区的 `evals/paired/replay_c2_closeout.py`） · [原续跑记录](glm-c2-continuation.md)

## 重跑入口

在当前仓库构建与验证，阶段 A、B 和 C 的 Python 测试用本机 Fake 传输。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo build -p jiguang-platform --examples --locked --offline

python3 evals/paired/replay_c2_closeout.py \
  --archive "$JG_C2_ARCHIVE" --freeze "$JG_C2_FREEZE" \
  --driver target/debug/examples/coding_pair_probe --output "$JG_C2_CLOSEOUT_OUT"
python3 evals/paired/replay_c2_solution.py \
  --freeze "$JG_C2_FREEZE" --driver target/debug/examples/coding_pair_probe \
  --output "$JG_C2_FULL_OUT"
```

归档、原始帧和裁判继续使用本机保留的冻结材料。输出路径须是冻结私有根下的新目录。Python 阶段测试的 `JG_PHASE_A_ENCODER`、`JG_PHASE_B_DRIVER` 和 `JG_PHASE_C_DRIVER` 分别使用本次构建的 `cache_probe_encoder`、`long_window_probe`、`coding_pair_probe`，`JG_PHASE_C_CONFIG` 指向同一冻结清单。

## 结果

| 离线场景 | 结果 |
| --- | --- |
| 冻结 C2 第 26 次后 | 第一次模型请求前派发 `verify(format)`。格式失败进入反馈，夹具主动结束观察 |
| 冻结 C2 第 29 次后 | 第 30 次真实工具输出产生八条定位诊断。本地 Fake 的下一次请求收到对应批次，修正后接受并自动派发 S3。写后工作区测试先后指出两个不同的冒烟夹具问题，局部修复后通过。执行原精确授权的格式命令，再在最终快照通过编译、工作区测试与格式 |
| 原失陷前缀的独立裁判 | 构建、格式、工作区回归及 11/11 行为通过。严格 Clippy 仍报告 `inspection.rs` 的八参数函数，独立完整交付未通过。该冻结任务的登记检查为 compile 和 format，吉光的终态为 `Completed` |
| 完整 Fake 编译修复 | 10 次模型请求，吉光 `Completed`，独立构建、格式、严格 Clippy、工作区回归和 11/11 行为全部通过 |
| 完整 Fake 方案修订 | 11 次模型请求，吉光 `Completed`，同一独立裁判全部通过 |
| 工作区验证 | 368 项 Rust 测试、30 项 Python 测试、格式检查、严格 Clippy 通过。注册 Clippy 的 Fake 验证该命令按登记派发、失败回执用于指导修复 |
| 三模型离线长窗口 | 近窗 Fake 输入 GPT-6.2 Sol 882,995、DeepSeek Flash 946,996、GLM-5.4 921,994 token，均通过锚点检查。裁剪后写入恢复均只落盘一次 |

同一候选执行两条完整 Fake 路径和真实 C2 归档回放。全程使用本地传输，外部模型请求为零。原归档分支的回放只证明吉光可继续受理、修复、验证和完成登记项目。真实模型的判断和未登记的代码质量还需要单独验收。 [脱敏回执与独立评分计数](evidence/0236-offline-acceptance.json)

## 长上下文的验证边界

离线阶段 B 用真实协议编码器校验前、中、后三处锚点，在裁剪后保留当前源文件字面值和 SHA，并验证重启只保留一次已生效写入。既有付费证据在不同候选构建上取得，DeepSeek 和 GLM 的近窗实报分别为 962,658 和 935,361 输入 token。OpenAI 的真实近窗用例在原放行规则下未发出。缓存命中和真实模型完成率需要同候选、同任务和有授权的对照。 [真实 B 阶段记录](../context-and-continuity/stage-b-results.md)

结构化方案的运行时入口为 `baseline-v4`，可用于三模型的现有连接。CLI 新建任务仍按既有 profile 规则选择。后续用同一工程任务离线验证 Responses、DeepSeek Messages 和 GLM Messages 的结构化闭环，再决定默认选择。 [跨模型续跑](../context-and-continuity/README.md#上下文与预算) · [现有 profile 能力](../../../crates/jiguang-core/src/profile.rs)
