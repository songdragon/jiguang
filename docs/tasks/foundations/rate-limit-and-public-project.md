# JG-0020 在模型服务限流窗口之后继续运行

[任务索引](../README.md) · [核心失败策略](README.md#读改验与模型适配) · [发布验收](release-baseline.md)

## 背景与原因

Responses 与 Messages 将 HTTP 429 和 503 映射到临时错误。核心按 250、500 ms 退避，
服务端要求等待更长时间时，这两次机会可能都落在限流窗口内，实际编程任务提前失败。

## 目标与验收

- [x] 两种 HTTP 适配器能读取 429 和 503 的 `Retry-After` 秒数或 HTTP 日期。
- [x] 核心按服务建议和既有退避中的较长值等待，保持重试次数、运行预算、用量结算和取消规则。
- [x] 回环夹具验证请求间隔，确定性测试覆盖截止、无效头与历史事件兼容。离线任务和协议恢复回归通过。

## 过程与取舍

适配器将网络提示解析成可选的毫秒值，随模型错误写入 `model_finished`。
秒数按非负整数字符串读取。HTTP 日期通过锁定的 `httpdate 1.0.3` 解析，
向上舍入到毫秒。缺少或无效的提示沿用本地退避。旧事件缺少该字段时可直接重放。
核心仍拥有调度与事件边界。若步数或 token 已用完，直接回到原有的预算结果。
若服务要求的等待无法容入截止时间，给出明确的预算终局。
等待期间可取消，模型调用和工具副作用仍由原有事件顺序控制。
[RFC 9110](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3) ·
[日期解析库](https://docs.rs/httpdate/1.0.3/httpdate/fn.parse_http_date.html)

## 验证与结果

在原实现上运行回环测试，OpenAI Responses 第一次被要求等待 1 秒，却在约 290 ms 后发出第二次请求。
同一测试修复后同时通过 Responses 的 429 和 Messages 的 503。
两种情况均等待至少 1 秒，下一次请求按正常路径返回，且两轮共执行零次工具。
确定性时钟用例验证等待可以取消，以及长等待超过剩余期限或已达到请求上限时可以立即结算。

macOS Rust 1.95 的格式、Clippy 和锁定 workspace 回归通过。macOS 和 Linux ARM64 的 Rust 1.89
各通过 83 个 Rust 测试，两次独立离线优化构建的二进制和依赖图在各平台分别一致。
两平台各通过 20 个 Fake 用例和 11 个协议恢复回环。

同一 macOS 候选用 OpenAI `gpt-6.2-sol` 在 7 次请求、28,067 token 内完成
`percent-encoding 2.3.2` 的严格解码 API。先复现缺失 API，最后四项 CLI 检查都绑定最终快照。
仓库外的保留测试、关闭默认特性、Rustdoc、文档测试和 Rust 1.51 编译通过。
同候选的 DeepSeek Flash 签名写后恢复跨两份构建通过，实际写入一次、对账一次。
[验证回执](evidence/0020-verification.json) · [公开项目补丁](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0020-http-retry-after/evidence/openai-percent-encoding.diff)
