# JG-0149 核对供应商上下文重试与三模型冷启动结果

[任务索引](../README.md) · [上一轮冷启动](../JG-0132-cross-layer-delivery/README.md#三模型同构建冷启动) · [桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 背景与验收

JG-0148 在已知工作区状态上完成了 Flash 搜索修复。需要从原始 Git 树验证同一候选的冷启动能力，并区分供应商拒绝单次输入、运行本地累计额度以及代理循环的重复观察。

- [x] 供应商拒绝后，根据已发送请求的实际载荷降低单次输入上限。保留一次缩短机会与已有预算控制。用同一协议桩核对旧请求重复发送和新请求实际缩短。
- [x] GPT-6.2 Sol、DeepSeek Flash 和 GLM-5.4 各从固定初始树独立执行事件分页与长行搜索。以同一候选、原题、登记验收、独立评分和每题 26,000 token 的本地上限运行，保留六个终局、改动和计量证据。
- [x] 用已有 Antigravity、ZCode 原始证据对比冷启动结果。按首写、重复观察、当前证据缺口、后续验收分别定位问题。

## 供应商重试

原逻辑减半的是配置上限，可能仍大于被供应商拒绝的实际请求。重试上限现在取原配置的一半和实际请求的四分之三中较小者。签名上下文或其他必要内容无法放入新的上限时，由本地准备阶段报出原因。供应商错误和预算预留仍在原事件中保留。

Responses 协议桩模拟 `context_length_exceeded`。原构建把 **17,758 字节**的请求原样再发一次，收到第二次拒绝。候选构建删去可省的历史，将下一次请求缩到 **4,797 字节**，协议桩正常返回。两次回放均使用本地服务，零实际用量。核心测试也覆盖一次成功回复之后继续使用缩小的上限、重试次数与反馈延续、签名前缀无法缩小时返回阻塞。 [协议回放](evidence/context-replay.json) · [复现脚本](evidence/context_replay.py)

## 三模型冷启动

六次运行从基准提交 `82e1879` 的干净树各自开始。原版任务和登记检查的哈希、同一候选二进制哈希和预算写入清单。每题要求合同评审，严格评分继续检查范围、行为、编译、格式、质量和回归。独立评分先要求全部必需文件都在补丁中，六例都未达到这个条件，后续检查未启动。桌面基准校验文件哈希后直接复用。 [冻结清单](evidence/cold-matrix/manifest.json) · [完整矩阵](evidence/cold-matrix/matrix.json)

| 模型 | 事件分页 | 长行搜索 | 实报 token |
| --- | --- | --- | ---: |
| GPT-6.2 Sol | 23 次工具操作仍未写入，剩余额度无法发下一请求 | 重复搜索和说明读取后停止，未写入 | 35,360 |
| DeepSeek Flash | 首写改变了 `inspection.rs`，调用者缺新增参数，存储层缺实现，编译失败后用完有效预算 | 已读搜索函数附近，仍缺远端辅助函数和说明源码，未写入 | 45,196 |
| GLM-5.4 | 同一批次重复读取三个文件，未写入 | 请求需要搜索函数余下部分和测试文件状态，未写入 | 17,783 |

六例全有计费回执，实报 **98,339 token**，上次为 **118,278**。首写由 2/6 降为 1/6，完整任务仍为 0/6。额度下降与更早停机同时出现。本轮没有供应商上下文拒绝，分页两例的额度终局来自吉光本地累计额度。桌面完整任务评分为 Antigravity 2/2、ZCode 1/2。Flash 搜索的 6/6 来自单独的检查点续作。 [对照明细](evidence/comparison.json) · [Flash 续作](../JG-0148-repair-progress-budget/README.md#真实续作)

## 下一步依据

短期优先解决首写之前如何选出一项能完成且有完整源码的工作。ZCode 建议按当前送模的同版本编号行判断重复，保留裁剪后补回源码的合法动作。Antigravity 建议用同快照证据消除重复验证，并在写后及早运行回归和严格检查。这次三份搜索账本显示，先要让模型取得可用的编辑证据，再用写后验证保证交付。 [ZCode 反馈](../JG-0073-blind-self-development/evidence/discussion-zcode.md) · [Antigravity 反馈](../JG-0073-blind-self-development/evidence/desktop-baseline/review-antigravity.txt) · [首写任务](../JG-0150-cold-first-edit-evidence/README.md)

候选通过格式、严格 Clippy、241 项 Rust 测试、20/20 离线任务和 4/4 中断恢复。使用原矩阵脚本可以重新生成任务和隔离树。 [离线任务](evidence/offline.json) · [签名恢复](evidence/recovery.json) · [矩阵脚本](../JG-0091-clean-tree-matrix/evidence/run_matrix.py)
