# JG-0132 在跨层冷启动任务中及早覆盖剩余交付项

[任务索引](../README.md) · [GPT 冷启动账本](../JG-0130-versioned-multi-range-repair/evidence/openai-events/ledger-summary.json)

GPT 分页冷测在正式独立评分前修改了 SQLite 实现，但没有接入 CLI 参数。实际可见行为已经报告 `status` 拒绝 `--run-id`，后续仍花了预算读取多份文件和搜索，直到剩余 2,744 token 停止。需要让循环在获取最小证据后按仍缺失的对外入口和独立回归安排行动。

- [ ] 用真实 GPT 冷启动账本核对首写后未完成的 CLI 契约，回放一轮范围受控的跟进，并验证保留当前版本和验收证据。
- [ ] 使用同一候选构建在两道冻结题上验证 GPT-6.2 Sol、DeepSeek Flash 和 GLM-5.4，按完整独立评分和逐阶段用量比较。桌面基准沿用已保存的工作区补丁和原评分。
