# JG-0297 封存 GPT-6.2 Sol 近窗候选和计数校验

[任务索引](../README.md) · [历史真实长窗账本](stage-b-results.md) · [本机长窗与 H4](README.md#实际窗口与缓存结果)

## 背景与验收

历史 B1 的 Sol 输入实报 240,223 token，编码为 254,658 字节。旧脚本把同一比例外推到 914,500 字节的构造上限，得到 862,663 token，低于 B2 目标下沿 870,000。Sol B2 因此从未发出。目标是让吉光产出可复现的近窗候选，并在发送前用绑定到同一份输入的供应商计数检查可达区间。

- [x] 从真实 Rust 近窗入口离线捕获 Responses 请求，核对三段证据均在最终编码里，并保留输入、输出和费用的保守预留。
- [x] 将计数请求和生成请求绑定在同一清单上。验证计数属于该输入，并拒绝低于目标、超过预留、错配或缺失的回执。
- [x] 在两个独立临时工作区重复构造，得到完全一致的请求和清单。测试既有 B 阶段本机流程。

## 候选与准入

历史 A1 采用交替单数字和标点，61,975 字节实报 61,174 输入 token。B1 的文本配比与请求形状不同。新版用原有三段证据、旧版本干扰和独立答案判定，改变定长合成填充的分隔方式。新材料的真实密度需要完整输入计数确认。合成 Git 提交固定分支、身份和时间，避免工作区校验回执随构造时间改变。 [A 阶段回执](evidence/0226-stage-a.json) · [B 阶段回执](evidence/0226-stage-b.json)

生成请求共 **900,754 字节**，吉光本地估算 **875,665 输入 token**。前、中、后三段证据分别位于编码输入的约 1.33%、45.45%、89.57%。独立计量取本地估算与编码字节加封装余量中的较高值，预留 **904,850 输入、4,000 输出 token**。计数必须进入 **870,000–904,850** 才能满足本候选的发送条件。Sol 官方独立输入上限为 922,000，总窗为 1,050,000 token，历史 B2 的本地计量上限为 920,000。 [模型规格](https://developers.openai.com/api/docs/models/gpt-6.2-sol) · [离线证据](evidence/0297-offline-preflight.json)

计数载荷复用生成请求中的模型、输入、指令、工具定义和推理设置。生成使用 Standard、30 分钟缓存写入和禁用供应商自动截断。计数与生成各有正文摘要，由同一清单绑定。OpenAI 官方说明计数调用免费，后续推理单独计费。按长窗 Standard 的最高输入类别和足额输出，本候选单次生成预留 **US$4.58425**。 [计数 API](https://developers.openai.com/api/reference/resources/responses/subresources/input_tokens/methods/count) · [计数费用说明](https://help.openai.com/en/articles/4936856-understanding-and-counting-tokens) · [缓存留存规则](https://developers.openai.com/api/docs/guides/prompt-caching)

## 复现与停止条件

```sh
cargo build --locked -p jiguang-platform --example long_window_probe
python3 -B evals/paired/sol_near_window.py prepare \
  --driver target/debug/examples/long_window_probe --output "$JG_SOL_PROBE_BUNDLE"
python3 -B evals/paired/sol_near_window.py check-count \
  --bundle "$JG_SOL_PROBE_BUNDLE" --sha256 "$JG_SOL_PROBE_SHA256" \
  --receipt "$JG_SOL_COUNT_RECEIPT"
```

本机回执文件记录计数请求的 `request_sha256`、`http_status` 和原始 JSON `response`。校验器只核对输入绑定、回执和预留。正式验收使用经授权的供应商原始回执。计数超出可发送区间、摘要不匹配、响应不完整或请求失败时停止。获授权后最多发送一次推理，使用封存的生成正文。验收要求实报输入进入目标区间、总用量完整且未超过预留、三段证据和合并结果全部正确。缺回执时保留费用预留，超额时停止，任何失败均不自动补跑。 校验入口（候选工作区的 `evals/paired/sol_near_window.py`）

最终封存摘要为 `c7805c81bf07384f0988ea8e7ab8b9eec5d5321b5e712c06cb579695be5adc03`。两次本机生成的清单和正文逐字节相同。模拟计数 890,000 通过，低于目标、超过预留、错配正文、缺字段和限频均被拦截。Python 80 项通过，1 项可选夹具跳过。供应商计数和生成调用各为 0。 [逐项结果](evidence/0297-offline-preflight.json)
