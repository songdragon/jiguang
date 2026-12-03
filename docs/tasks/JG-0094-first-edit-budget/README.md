# JG-0094 为 Flash 首次编辑保留输出额度

[任务索引](../README.md) · [V9 请求与账本](../JG-0093-flash-prompt-projection/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

V9 最后给模型的续写额度是 232 token。事件 58 的请求即使收紧源码视图仍达 33,794 字节，超过上限后一次裁掉 9 条工具记录。源码视图从被裁过的记录重建，已读内容也随消息丢失。

- [x] 普通 Flash 请求把精确源码的历史来源与工具消息裁剪分开，原版本号和过期判断仍有效。
- [x] 在已有可编辑范围的连续探索之后预留首次编辑输出。使用原本的累计、单请求和工具上限。
- [x] 用 V8 与 V9 的相同历史序列比对请求与预算，再用同一独立评分执行一次 V10 官方事件分页原题。

## 实现

`--profile deepseek-flash-messages-v10` 显式启用。请求需处在首次改动前，存在待写入的登记回归文件，最近连续观察至少六次成功的只读探索，并已读到原题明确点名的源码。满足条件后，请求提示只做一个有确切源码依据的改动。若需要补充，指定一个精确范围。

首次编辑请求先按每文件 3 KiB、总计 8 KiB 投影源码。累计额度低于两次配置输出时，源码总额降至 3 KiB。读取回执和源文本共用同一份原始历史，但分开组织进提示。收紧工具消息后，已知仍为当前版本的源码可以保留原绝对版本号。发送的原生工具调用仍与结果成对，预算极紧时可以裁掉整组。请求为本次编辑预留最多 2,048 token 的最低输出，受配置上限约束。权限、签名恢复和普通完成判定沿用原约束。登记回归的工具槽位预留沿用已有机制。

## 离线回放

V8、V9 控制组分别与原请求逐字节一致。模拟保持历史动作、已计量消耗和剩余额度。用原请求形状和实际用量配对校准比例，再把这个比例用于新请求。表中输出是模拟预留，真实运行以自身回执结算。

| 原样本 | 原请求总字节 | V10 投影总字节 | 最后一次请求输出预留 |
| --- | ---: | ---: | ---: |
| V8 分页 · 9 请求 | 209,059 | 184,833 | 2,331 → 4,369 |
| V9 分页 · 10 请求 | 223,667 | 200,433 | 232 → 2,335 |

V9 样本的 `inspection.rs` 补读前，原请求中 69 行全丢失，V10 投影保留了全部 69 行。V8 样本的旧 CLI 命令补读在 V10 中已完整可见，SQLite 和 inspection 范围仍有缺口。

在隔离检出先应用 [JG-0092 回放夹具](../JG-0092-receipt-calibration/evidence/trace-calibration.diff)，再应用 [V10 配对校准片段](evidence/replay-first-edit.diff)，离线构建 `trace_request_visibility`。运行 [回放脚本](evidence/replay.py) 时用原 V8、V9 隔离样本的 SQLite 账本和私有协议回放作为输入。公开证据仅保存汇总。 [逐请求比对](evidence/replay.json)

## 官方复验

V10 在原干净树、原题和相同的 64,000 token、32,000 字节上限下运行一次。请求从 V9 的 10 次降到 9 次，累计用量从 62,336 降到 **57,992 token**，其中输入 54,904、输出 3,088。没有未计量请求、超额或供应商错误。最后一次实际发送的请求获得 4,551 token 输出额度，模型继续选择读取。首次编辑仍未发生，独立评分未通过。

精确重建了本次 9 份原请求。V10 读取 20 次，V9 是 10 次。V10 有 11 次整段已读过的读取，这 11 次都补回了请求里实际缺失的行。6 份请求附有首次编辑提示，提示并未让该样本进入编辑。当前的 8 KiB 总额会被最近读取的几个范围占满，源码视图独立保留了历史来源，仍可能在分配时遗漏短而可编辑的范围。 [官方评分及额度流水](evidence/official-receipt.json) · [精确请求重建](evidence/official-wire.json) · [封存参数](evidence/official-manifest.json) · [CLI 输出](evidence/run.log)

## 紧预算下的源码分配复核

用同一份 V10 账本试了两种源码分配。回放里，实际请求在所有后来再次读取的范围中共保留 15 行；按命名文件均分提高到 147 行；优先保留较短的已读片段提高到 223 行，并让三次 `inspection.rs` 补读前的 69 行完整可见。请求总字节保持在 201 KB 左右。两种方案都存在剩余缺口，实际首写行为尚未验证。此次复核用完官方 V10 已保存的数据，无追加模型调用。 [分配对照](evidence/source-allocation-experiment.json)

复现时在相同隔离源码和回放夹具上应用[分配实验片段](evidence/source-allocation-experiment.diff)。分别用 `JIGUANG_DIAGNOSTIC_BALANCE=1` 或 `JIGUANG_DIAGNOSTIC_SHORT_FIRST=1` 运行，以逐字节重建的 V10 请求作为 `JIGUANG_DIAGNOSTIC_CALIBRATION_WIRE`，并开启 `JIGUANG_DIAGNOSTIC_ALLOW_CHANGED_LENGTH`。最近一批原生调用和工具结果仍按 [DeepSeek Messages 协议](https://api-docs.deepseek.com/guides/anthropic_api/) 配对。

## 验证

Rustfmt、严格 Clippy 和 154 项 Rust 测试通过。固定离线评估通过 20/20，写后恢复 4/4，Messages 恢复夹具 3/3、签名前缀夹具 8/8。
