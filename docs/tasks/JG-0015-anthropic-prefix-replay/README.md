# JG-0015 Claude 请求前缀兼容

[任务索引](../README.md) · [Messages 适配](../JG-0010-messages-adapter/README.md)

## 背景与原因

Claude Sonnet 5.5 等型号会校验返回的思考块之前的系统提示、工具表和早期消息。吉光按当前任务和验收证据重建每轮输入，历史工具结果的预览长度也可以随预算变化。即使签名块本身原样回放，这些变化也会使前缀校验失败。 [吉光上下文构造](../../../crates/jiguang-core/src/context.rs) · [Claude 前缀校验](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks)

## 目标与验收

- [x] 在具体的模型和连接配置中声明前缀约束。请求经真实编码后校验签名之前的内容，稳定位于签名前的系统提示、工具表、历史消息和块顺序。
- [x] 从工具批次正常回填和进程重启后的同一 Task 分别验证。将新任务事实、核验结果和恢复提示放在签名前缀之后，当前任务版本和工作区快照继续由核心核对。
- [x] 验证前缀无法恢复、工具表变化和预算不足时的恢复路径。兼容性判断和上下文收缩仍纳入现有预算，缺少必需状态时报可诊断结果。
- [x] 用本地 HTTP 夹具模拟服务端逐轮前缀核验。
- [ ] （暂缓）以官方账号运行同一组读改验、成组工具回填和真实写后恢复，记录所用模型和协议回执。

## 过程与取舍

Sonnet 5.5 默认以自适应模式连接。适配器保存实际发送的 `system`、`tools` 和消息前缀，以及完整关闭的 assistant 工具回合。内容沿用私有目录的权限、摘要和 1 MiB 单记录上限。账本在副作用之前提交工具批次及引用。需要续跑时，从最新兼容的批次复用前缀，在紧邻的工具结果后追加当前任务事实。新的运行指令单独用末尾 system 消息表达。 [前缀校验](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks) · [中途 system 消息](https://platform.claude.com/docs/en/build-with-claude/mid-conversation-system-messages)

同配置的前缀继续计入输入字节和 token 预算。已有签名且还需要新验收时，预算准入不会裁掉该锚点。增加输入预算可以保留原前缀重试。工具表产生结构变化或私有记录无法核验时停止该回放，保留账本中已经结算的结果供原配置重试或换模型继续。验收已齐全且无恢复批次时，仍可走独立的无工具结束请求。

## 验证与结果

macOS 和 Fedora aarch64 各通过八个回环场景。服务端夹具核对重启后的回填与下一轮请求，比较完整的先前消息、工具表、系统提示和 assistant 内容。后续工具结果按原 ID 回填，新用户输入位于这些结果之后。私有前缀缺失或篡改时，同配置在联网前停止，换协议后根据账本继续。模拟官方前缀拒绝返回可诊断的阻塞。预算用例另覆盖无未结工具批次时缩小输入预算，保留已结算的写入并发出零模型请求。工具表变化由适配器的独立测试直接构造。

macOS Rust 1.95、macOS Rust 1.89 和 Linux aarch64 Rust 1.89 的锁定测试各通过 58 项。格式、Clippy 和两平台的 20 个离线评估通过。macOS 同构建通过 Sonnet 5 的七个旧回环用例及 DeepSeek 官方写后签名恢复。`ANTHROPIC_API_KEY` 未配置，Sonnet 5.5 官方复跑待验。 [逐平台回执](evidence/prefix-replay-verification.json) · [复跑入口](../../../evals/README.md#真实模型基线)
