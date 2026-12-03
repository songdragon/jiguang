# JG-0176 校准回归请求并恢复编译修复现场

[任务索引](../README.md) · [上轮终审与输出截断](../JG-0175-finish-recorded-candidates/README.md)

## 目标与验收

GLM 搜索在 2,500 输出 token 内未写出回归，原任务仍余 6,347 token。Flash 搜索的编译修复来回改变共享函数签名，最新工作树再次出现四处参数数量错误，原切片仍余 5,743 token。从原账本推进两个已知断点，在独立验证中检验实际提交。

- [x] 用稳定的同任务输入回执校准 GLM 的压缩回归请求，在 6,347 的原余量内恢复创建工具，且保留项目指引和 Fake CLI 夹具。真实调用完成测试落盘。
- [x] 用冻结实现和前缀截断故障分别检查 GLM 测试，区分格式差异和匹配行为。把定位持久化工具结果与构造可触发缺陷的夹具要求保留在压缩请求中。
- [x] Flash 在遭遇连续的签名修复后，重新读出当前版本的共享定义与曾被修改的调用点。将原格式要求和两个位置的编辑参数放进同一请求，在原额度内回放并真实验证。
- [ ] GLM 回归拒绝前缀截断，补齐工具说明后通过独立评分。Flash 搜索通过编译、质量、充分的回归及机器终审。三个候选的同构建冷启动矩阵仍待完成。

## 实现与证据

GLM 压缩回归请求允许借用同任务、同模型绑定下已经度量的普通请求。至少需要三份可比较大小的回执，输入预留保留密度余量和协议开销，并额外计入超出采样范围的非 ASCII 字节。独立回放的旧构建在剩余 6,347 时仍预留约 7,879 输入和至少 2,048 输出，未发请求。最终代码携带新增的断言指引后，预留 2,878 输入和 3,469 输出，只提供创建指定测试的工具。 [回放程序](evidence/replay.py) · [回放结果](evidence/replay.json)

真实 GLM 在加入断言指引前的中间构建上实报输入 **1,778**、输出 **1,624**，写入测试，五项登记检查通过，余量 2,945。原实现运行该测试时仅因缺少省略号失败。保留单行省略号并限制在 512 字节、仍只取行首的故障版本通过了该测试，但被独立长行检查拒绝。生成测试的字面量起点在第 400 字节，且用整段 JSONL 做字符串包含判断。最终提示保留夹具契约，同时要求将断言落到同一个执行 ID 的 `tool_finished.result.output`，并让输入触发原故障。新的提示已通过离线编码验证。 [真实账本](evidence/glm-search/events.jsonl) · [模型测试](evidence/glm-search/search_preview.rs) · [故障补丁](evidence/glm-search/prefix-only.diff) · [故障版本的测试结果](evidence/glm-search/glm-prefix-mutant.log) · [独立反例](evidence/glm-search/prefix-only-holdout.log)

Flash 从同一个编译器指认的函数定位先前改过的调用，允许查找最近有限数量的确认文件写入。旧改动只用于定位，执行前仍使用当前观察的源码和版本。聚焦请求保留项目规则、原任务和编译诊断，移除与登记工具重复的检查命令。新的冻结回放把请求从 10,648 降到 10,226 字节，并同时显示共享定义及变更调用点，输出预留 2,100。真实 Flash 的中间构建实报输入 **2,737**、输出 **215**，返回的 `edit_file` 参数校验失败，工作区未写入，余量 2,791。最终提示已明确说明整数版本和每个独立范围各自使用一组旧、新字符串，该版经过离线编码验证。 [当前编译产物](evidence/flash-search-compile.stderr) · [真实账本](evidence/flash-search/events.jsonl) · [终端日志](evidence/flash-search/flash-search.log)

本轮两次真实请求共 **6,354 token**。GPT 沿用长行搜索的 6/6 独立评分和机器终审。Antigravity 与 ZCode 沿用原题面、原答复和独立评分。 [GPT 终审](../JG-0175-finish-recorded-candidates/README.md#真实续作结果) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

当前构建通过格式检查、严格 Clippy、269 项 Rust 测试、20 项 Fake 任务和 8 个 Messages 签名前缀场景。4 项 Fake 中断均恢复，Fake 任务误报完成为 0。ZCode 进程存在且窗口为 0，临时项目尚待界面核对与清理。

[JG-0177](../JG-0177-scoped-regression-and-search-matrix/README.md) 记录搜索的三模型冷启动，以及 Flash 编译修复、GLM 受限编辑和 GPT 完整终审的结果。
