# JG-0127 在回归修复时消除跨测试文件的未定义依赖

[任务索引](../README.md) · [Flash 最新编译证据](../JG-0126-scoped-closeout-repairs/evidence/deepseek/regression-diagnostic.txt)

## 背景与目标

Flash 修复 CLI 验收参数时从兄弟测试复制了 `self.acceptance(...)` 和 `verify(...)` 两个调用。Rust 集成测试各自编译，目标文件没有这些定义。第二次请求解决了前一个，目标文件仍有一个 E0425，之后因预算停止。需要把当前目标文件缺少的符号与兄弟文件中已观察到的定义直接对应，避免模型再次只复制调用。

## 验收

- [x] 用最新真实检查点回放 E0425。只读取当前诊断的必要范围和已观察到的辅助函数定义。提示词明确目标文件需要完整定义或独立构造，并保留现有测试动作、原题要求和旧文本安全检查。
- [ ] 先运行独立的新增回归，再复验公开与保留行为、质量和缺失的工具说明。保留 Flash 实报用量、补丁与完整评分。
- [ ] 用同构建按冻结题面和独立评分启动两道任务，分别验证 GPT-6.2 Sol 与 DeepSeek Flash。GPT 现有长行搜索续作仅用作成功诊断样本。

## 实现与结果

只在当前注册回归有一条确切的未定义函数诊断、目标路径与已确认写入匹配、兄弟测试中能找到同名完整定义时，提供只覆盖调用行的版本化编辑。模型可内联表达式或给出完整局部定义。修复请求保留原任务及项目指令，并将同目录证据缩至实际定义。诊断不同或证据不完整时，沿已有回归修复路径处理。[精确回放](evidence/replay.json)

冻结检查点上，模型输入从 **15,212** 降到 **5,688 字节**。按 Flash 官方适配器现用公式预留 2,972 输入 token，原剩余 3,843 token 可以再预留至少 768 输出。该数字来自回放估算，真实结算单独记录。

Flash 官方续作的追加上限为 11,000 token，实报 **5,431 token**。首个请求内联了 `verify` 动作，两条回归都开始执行，但 Fake 脚本的 `ScriptEntry` 解析失败。第二个请求的旧文本与观察不匹配，原候选补丁未补齐工具说明，独立评分仍未通过。当前失败已经从编译推进到脚本协议。此续作链累计 **61,100 token**，计入已有旁支后的同题总量为 **77,716 token**。[官方用量及评分](evidence/deepseek/receipt.json) · [逐请求账本](evidence/deepseek/ledger-summary.json) · [原始补丁](evidence/deepseek/candidate.diff) · [回归诊断](evidence/deepseek/regression-diagnostic.txt)

216 项 Rust 测试、格式、严格 Clippy、离线任务 20/20、写后恢复 4/4 和签名 Messages 回放通过。已有 GPT 长行搜索通过记录仍有效，冷启动矩阵仍待验证。[离线结果](evidence/offline.json) · [签名恢复](evidence/recovery.json)

脚本协议诊断与真实工具定义回放见 [JG-0128](../JG-0128-fake-regression-contract/README.md)。
