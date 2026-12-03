# JG-0124 验证回归用例确实执行并聚焦 CLI 参数修复

[任务索引](../README.md) · [首次发现](../JG-0123-regression-fixture-evidence/README.md) · [固定桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与目标

Flash 的 Cargo 回归命令成功退出，实际执行了 0 个用例，吉光提前进入合同复核。GPT 的回归第二次运行在 CLI 解析阶段缺 `--verify`，运行时未能把模型引导到可以直接编辑的调用函数。两处均可从当前工作区和真实验收输出聚焦。

## 实现与取舍

- [x] 对 `after_write` 指定的单 Rust 集成测试目标，保留实际退出码和原始输出。只有命令、目标文件与标准测试输出均匹配时，才把明确的零测试结果记为验收失败。既有账本兼容读取。
- [x] 定向修复在回归完成前继续处理缺口。GPT 将唯一含 `run` 的当前测试函数作为版本限定编辑范围，保留已观察的 CLI 验收和 Fake 脚本范例。Flash 将明确的零测试诊断交给现有回归修复路线。小预算时压缩范例，优先保留实际命令、验收、Fake 参数和读取持久化输出的源码片段。
- [x] 核对原桌面基准的四份输入、四份答复、四份补丁及四份评分的散列值，同时通过全量本地验证。

## 验证与结果

GPT 从真实失败检查点用本地 Responses 夹具重放，请求 17,046 字节，明确指出缺 `--verify`，且只开放 `edit_lines` 修改第 80–117 行。原补丁保持字节不变。Flash 用固定的一行注释和真实 Cargo 命令重演。旧版把退出码 0 记为通过，新版保留退出码 0 并记为验收失败。[协议回放](evidence/replay.json) · [回放脚本](evidence/replay.py)

Flash 的本地回放在第二次请求前剩 7,570 token。仅修正零测试判定、尚未压缩范例时，修复需要估算输入 7,563 和至少 1,024 输出 token，无法发送。保留与当前修复有关的范例片段后，请求为 3,896 字节，预留输入 4,024、输出 3,546 token，定向修复得以发送。这里使用本地协议夹具的保守字节估算，真实官方 API 用量以供应商回执为准。[压缩前的准入诊断](evidence/without-compaction.txt) · [准入账本](evidence/replay.json)

Rust 213 项测试、格式、严格 Clippy、离线任务 20/20、写后恢复 4/4、签名 Messages 恢复预期结果均通过。本阶段没有调用计费模型。上一阶段两款官方续作的独立评分仍为未通过，下次实跑需要复验真正执行的回归、工具说明交付和同构建冷启动结果。[离线任务](evidence/offline.json) · [签名恢复](evidence/recovery.json) · [上轮实跑结果](../JG-0123-regression-fixture-evidence/README.md#真实续作)

复核阶段的剩余交付与预算问题见 [JG-0125](../JG-0125-contract-review-budget/README.md)。
