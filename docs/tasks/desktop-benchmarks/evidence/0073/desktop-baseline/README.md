# 固定桌面基准

这四份结果对应 2026-12-03 的两道同题。后续运行吉光候选时沿用这份桌面结果。
[基准清单](manifest.json) 固定题目起点、实际使用的模型、权限、捕获范围、评分和各文件 SHA-256。

| 应用与题目 | 实际题面 | 应用答复 | 最终补丁 | 独立评分 |
| --- | --- | --- | --- | --- |
| Antigravity · 事件分页 | [输入](antigravity-events/task.txt) | [可访问性界面文本](antigravity-events/output.txt) | [补丁](antigravity-events/candidate.diff) | [通过](antigravity-events/grade.json) |
| Antigravity · 长行搜索 | [输入](antigravity-search/task.txt) | [可访问性界面摘录](antigravity-search/output.txt) | [补丁](antigravity-search/candidate.diff) | [通过](antigravity-search/grade.json) |
| ZCode · 事件分页 | [输入](zcode-events/task.txt) | [应用复制](zcode-events/output.txt) | [补丁](zcode-events/candidate.diff) | [通过](zcode-events/grade.json) |
| ZCode · 长行搜索 | [输入](zcode-search/task.txt) | [界面摘录和最后一条回复](zcode-search/output.txt) | [补丁](zcode-search/candidate.diff) | [未通过](zcode-search/grade.json) |

`task.txt` 是当时发给桌面应用的完整任务文本，包含当次隔离工作树和检查程序的绝对路径。
实际重跑验收时用 [grade.py](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0073-blind-self-development/evidence/grade.py) 的 `prepare` 重建工作树、工作目录和参数。
答复摘录保留可核对到的界面原文，补丁和独立评分完整。ZCode 搜索的最后一句报告重新运行
检查，冻结的独立评分发现严格质量与新增回归未通过。

复盘使用[同一输入](../discussion-input.md)，对应 [Antigravity 界面原文](review-antigravity.txt)
和 [ZCode 反馈记录](../discussion-zcode.md)。[ZCode 原会话](../zcode-original-feedback.md) 单独保留。

四个补丁的 SHA-256 与原始评分一致，并在同一固定 Git 树上分别通过了 `git apply --check`。
复算分数时可将任一补丁应用到由 `prepare` 创建的干净树，再执行 `judge`。
