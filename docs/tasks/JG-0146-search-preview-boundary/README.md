# JG-0146 验收长行搜索的 UTF-8 预览上限

[任务索引](../README.md) · [最新 Flash 补丁](../JG-0145-review-continuation-budget/evidence/official-boundary-run/deepseek-search/candidate.diff) · [公开边界复现](../JG-0145-review-continuation-budget/evidence/search-boundary-final.json)

## 背景与验收

Flash 搜索补丁已覆盖三个要求路径并保持登记检查通过。六项独立评分中仍有隐藏行为失败。根据题目公开要求单独构造的长行预览为 516 UTF-8 字节，上限为 512。

- [ ] 将公开复现作为续作中的可执行证据。保留冻结的独立评分条件，记录预算与补丁的 SHA-256。
- [ ] 吉光修改实际搜索实现，回归继续验证持久化工具输出。覆盖省略号的字节和 UTF-8 边界，再用固定六项评分重新验证。
- [ ] 对比原始候选、续作结果和桌面分数。冷启动矩阵单独记录。
