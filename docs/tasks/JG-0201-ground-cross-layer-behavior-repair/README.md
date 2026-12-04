# JG-0201 按故障证据定位跨层行为修复

[任务索引](../README.md)

## 背景与原因

[JG-0200](../JG-0200-retain-added-dependency-during-repair/README.md) 已使 Flash 使用
正确的依赖名并通过编译。公开检查在无 `--limit` 的路径上返回 SQLite
`datatype mismatch`。当前行为修复以最后编辑的文件定位，导致可用编辑范围仍停在
CLI 调用方。最后一轮预检也因请求估算高于剩余任务预算而停止。

## 目标与验收

- [ ] 优先使用已观察的错误位置、调用和版本证据决定编辑范围。
- [ ] 证据无法唯一定位时，保留最相关的调用和依赖，允许在受限范围内继续调查。
- [ ] 按原检查点余额验证公开测试的默认分支，并追踪完成全部登记与独立验收所需用量。

## 过程与取舍

用 [真实运行账本](../JG-0200-retain-added-dependency-during-repair/evidence/after/deepseek-events/events.jsonl)
和 [SQLite 原探针](../JG-0199-closeout-reproduction-and-scoped-edit/evidence/flash-scoped-edit/storage-query-check.json)
重放。将调用连接、行为修复和任务终审分别按实际请求观察，沿用原任务和桌面输出。

## 验证与结果
