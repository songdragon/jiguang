# JG-0163 最后一次写入后的本地验收

[任务索引](../README.md) · [定向回归修复](../JG-0162-scoped-regression-repair/README.md)

## 背景与验收

普通模型写入用完请求步数时，循环可能在两项登记检查都未执行的情况下结束。已授权的单文件格式化和验收不消耗模型请求。

- [x] 用普通 Fake 写入复现 `--max-steps 1` 下跳过登记检查。
- [x] 当本轮确认写入，模型请求或 token 预算达到限制，且有匹配该文件的格式化授权时，进入已有的写后验收。保留工具预算、取消、时限和机器审查规则。
- [x] 回放真实 Flash 写入，在独立构建目录完成格式化和五项复验。将待机器审查的状态与已通过的工作区证据一起记录。

## 过程与结果

模型回复的工具批次落盘执行后，`closeout_format` 决定是否进入已有本地验收。定向编辑沿用原路径。普通写入在没有下一轮模型预算时也能进入该路径。只有格式检查失败，且工具额度够跑格式化和全部复验时，吉光执行授权命令。登记检查证据仍绑定格式化后的快照。

新增 CLI 回归先在旧实现上失败。旧实现只调用一次写工具，两项登记检查均缺少证据。新实现覆盖三个场景。一次请求后可以格式化并完成，要求机器审查时登记检查通过并保留 `BudgetExhausted`，工具额度不足时保持格式化前的文件与失败证据。 [CLI 回归](../../../crates/jiguang-cli/tests/completion_contract.rs)

在新的 Cargo 目录回放 Flash 的真实编辑参数，仅根据这一轮已展示的源码重绑定版本号。一次模拟 Messages 响应触发登记回归、其余检查、授权格式化和全部五项复验。候选补丁 SHA-256 与此前独立 6/6 的格式化产物完全一致。此次 13 个本地工具调用消耗 0 个付费请求。模型轮数为一，机器审查仍待处理。 [复现](evidence/replay_flash.py) · [回放](evidence/flash-replay.json) · [事件](evidence/flash-replay-events.jsonl) · [同一 SHA 的独立评分](../JG-0162-scoped-regression-repair/evidence/flash-formatted/grade.json)

单独对该工作区调用真实 Flash 机器审查。请求体为 25,739 字节，实报 6,962 输入、270 输出，共 7,232 token。模型拿最后一轮列目录和读测试文件，全部登记证据仍有效，机器审查没有收到判定。该路径转入 [JG-0165](../JG-0165-final-review-decision/README.md)。 [官方回执](evidence/flash-review-events.jsonl)

格式、严格 Clippy、254 项 Rust 测试、20 道离线题、4 道写后恢复和 8 个签名 Messages 场景通过。
