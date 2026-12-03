# JG-0146 验收长行搜索的 UTF-8 预览上限

[任务索引](../README.md) · [最新 Flash 补丁](../JG-0145-review-continuation-budget/evidence/official-boundary-run/deepseek-search/candidate.diff) · [公开边界复现](../JG-0145-review-continuation-budget/evidence/search-boundary-final.json)

## 背景与验收

Flash 搜索补丁已覆盖三个要求路径并保持登记检查通过。六项独立评分中仍有隐藏行为失败。根据题目公开要求单独构造的长行预览为 516 UTF-8 字节，上限为 512。

- [x] 将公开复现作为续作中的可执行证据。保留冻结的独立评分条件，记录预算与补丁的 SHA-256。
- [x] 吉光修改实际搜索实现，回归继续验证持久化工具输出。覆盖省略号的字节和 UTF-8 边界，再用固定六项评分重新验证。
- [x] 对比原始候选、续作结果和桌面分数。冷启动矩阵单独记录。

## 续作证据

保留原五条登记验收，追加 `preview-utf8`，在同一份 5/6 补丁上刷新检查。Flash 首轮检索得到了命中行、函数声明和唯一调用点，下一份请求只呈现命中行附近 14 行。Flash 请求补充完整函数、调用点和版本号，工作区无写入。[首次续作回执](evidence/official/deepseek-search/receipt.json)

验证上下文现在从同一文件的近期已结算检索中，优先保留最接近命中行的 Rust 函数、附近定义和唯一的远端调用点。实际内容仍取自当前工作区版本的已记录读取，精确编辑仍须用同一个 `version_id`。离线回放的可见行从 57–70 扩到 10–105 和 508–521，使用已有读取，无额外工具调用。[离线回放](evidence/replay.json) · [复现脚本](evidence/replay.py)

只补函数与调用点的构建得到 `NeedsInput`，模型要求此前缺失的字符边界函数和常量。最终构建补齐这些行后，Flash 通过 `edit_file` 写入，吉光重验六个登记检查。模型把省略号扣减改写成等价计算，向外对齐字符边界的问题仍在。`preview-utf8` 和格式检查失败，独立评分 4/6。保留首轮 5/6 补丁作为当前最佳候选。[缺少辅助定义的回执](evidence/official-context/deepseek-search/receipt.json) · [最终续作回执](evidence/official-final/deepseek-search/receipt.json) · [独立评分](evidence/official-final/deepseek-search/grade.json)

三次 Flash 续作分别实报 9,470、4,839 和 5,551 token。最后一次在 1/1 模型请求上限处停止，12,000 本地总额度尚余 6,449。后续覆盖非编译类失败中公式未改变结果的情形。[预算与进度](../JG-0148-repair-progress-budget/README.md)

## 最终独立验收

JG-0148 的重复断言提示和精简请求推进了同一续作。Flash 生成的改动把公开用例从 516 降至 504 字节，独立行为转为通过。经吉光的离线单文件格式化和复验，续作结果由此前最好 5/6 提高到 6/6。冻结的同题桌面独立评分为 Antigravity 6/6、ZCode 4/6。此次 Flash 结果来自检查点续作，其中包含公开边界复现。 [Flash 最终补丁](../JG-0148-repair-progress-budget/evidence/format-only/deepseek-search/candidate.diff) · [独立评分](../JG-0148-repair-progress-budget/evidence/format-only/deepseek-search/grade.json) · [桌面原始证据](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)
