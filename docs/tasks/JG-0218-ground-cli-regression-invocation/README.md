# JG-0218 对齐 CLI 回归的启动示例和失败诊断

[任务索引](../README.md) · [Flash 首写实跑](../JG-0216-limit-grounded-first-edit-effort/README.md)
· [GLM 首写实跑](../JG-0214-ground-requested-tool-source/README.md)

## 背景与原因

两条原长行搜索账本都到了注册回归的创建阶段。Flash 的测试启动把路径传给 `--accept`，
还重复传了 `--fake-script`，以及把持久化事件的 `kind` 当成 `event`。GLM 的创建请求超时。
离线回放显示，创建请求把已有脚本参数的启动助手与裸命令示例混在一起。Flash 的后续
修复请求只保留外层退出状态断言，丢失同一 panic 块内的 CLI 参数报错。

## 目标与验收

- [x] 已读到匹配的助手时，只呈现点名测试的实际调用方式和持久化事件形状。
- [x] 在带版本的修复请求中保留同一失败块内的有界子进程错误。
- [x] 对两款模型回放原检查点。按原有任务额度取得实测、用量与原独立验收结果。

## 过程与取舍

已观测源码同时包含初始化、内联验收参数、Fake 动作和辅助函数自动加脚本时，发送与
该辅助函数匹配的调用。创建阶段附带真实 `kind`、配对 ID 和 `result.output` 示例。
未知助手保留原有直接 CLI 用法。

修复端从相同的 Rust panic 块内提取有界的子进程参数诊断，遇到断言值或下一个 panic
停止读取。若错误发生在已登记测试共享的启动助手中，核心先在该测试文件内定位失败测试
的真实声明，再读取可编辑范围。原版本、工作区、工具及后续检查约束继续适用。

## 验证与结果

两次原创建检查点的候选协议体包含助手调用和持久化事件示例。Flash 修复检查点仍在
5,519 token 原余额之内，包含真实 `--accept` 报错、当前带版本的测试调用及质量诊断。
候选预留 4,441 输入与 1,078 输出 token。三个检查点的对照均为离线回放。
[编码回放对照](evidence/replay.json)

### 真实复验

冻结构建 `3116eb6`。Flash 从已写回归且失败的快照续跑，沿用 5,519 token 剩余预算。
请求发送成功，实报 3,900 token，实际调用点与内层错误已送达。模型仍报告缺少事件解析
助手和文件开头的原文，返回 `NeedsInput`，未产生写入。独立评分判定范围未满足，补丁与
续跑前同 SHA。回放确认当前的 `source_view` 仍省略了本地已经读到的事件解析函数。
[请求账本](evidence/flash-resume/events.jsonl) · [终局和独立评分](evidence/flash-resume/result.json)

GLM 用同一题从干净工作树起跑，额度 26,000 token，四次请求均有实报，合计 16,523 token。
首次生产写入可编译，但把省略号的码点当成字节数，公开行为检查报无符号减法溢出。
通用请求随后生成了测试，使用了实际 CLI 不接受的 `--prompt`。本次从未进入须有当前行为
通过证据的定向回归创建，因此真实运行没有检验新创建提示。其终局为 `BudgetExhausted`，
工具说明未交付，未通过独立范围门槛，六项独立评分没有运行。
[矩阵与用量](evidence/glm-cold/matrix.json) · [公开行为](evidence/glm-cold/behavior-diagnostic.txt)
· [新增回归](evidence/glm-cold/regression-diagnostic.txt)

### 对照后的下一步

ZCode 建议依据实际送模的源码判断是否应补读。Flash 的欠缺已经定位到投影阶段，应优先
保留事件解析、启动助手和失败测试的完整编辑片段。Antigravity 建议更早消化写后失败；
GLM 已得到生产缺陷回执，但通用请求仍把测试生成当成进展。应在请求规划先选择可以解决
当前生产错误的有界窗口，再进入登记回归的交付阶段。GLM 终局的离线续作依然因预留拦截，
余额 9,477 token，所选请求估计 21,484 输入和 2,048 输出。没有进行重复付费尝试。
[桌面反馈](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)
· [GLM 终局重放](evidence/glm-resume-replay.json)

格式、严格 Clippy、317 项 Rust 测试、Fake 20/20、写后恢复 4/4 和签名 Messages 夹具通过。
[离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json) · [证据校验和](evidence/sha256.json)
