# JG-0075 提早执行新增的登记回归

[任务索引](../README.md) · [固定同题](../JG-0073-blind-self-development/README.md)

## 背景和目标

GPT-6.2 Sol 在两道同题上已交付通过功能与保留用例的补丁，新增回归本身仍失败。
第一次执行宽泛的质量检查时，分页和搜索已分别用掉 46 和 43 个工具调用。
因此优先给模型反馈单个新增回归的真实失败，留出修正、复验和最终结案的窗口。
沿用两款桌面的[冻结基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)。

## 复核

在固定起点的两棵干净树分别应用两份 GPT 冻结补丁。从已锁定的本地依赖独立执行
`cargo test -p jiguang-cli --test event_pages --locked --offline`
和 `cargo test -p jiguang-cli --test search_preview --locked --offline`。
无需完整工作区测试，两条命令立即暴露各自的实际失败。

| 任务 | 回归失败 |
| --- | --- |
| 分页 | `Event version conflict for task other at version 0.`，夹具先为另一个任务写 Run，缺少任务创建事件。 |
| 搜索 | `the following required arguments were not provided: --verify <JSON_ARGV>`，Fake CLI 调用缺少验收登记。 |

## 候选行为和验收

- [ ] 调用方明确登记回归检查及触发路径。由已确认写入触发，等待该批工具结算后，
  从当前工作区快照走现有 Verify 执行入口。检查需为本次 Run 的现行登记，沿用
  预算、权限、取消和失败结算，不从路径或命令名称推断执行许可。
- [ ] 触发一次即可，模型先获得通过或具体诊断；没有新写入或检查已经尝试时省去
  自动触发。后续文件变化仍由现有快照证据决定是否需要重新运行。
- [ ] Fake 用例覆盖文件写入成功、写入未确认、工具额度不足、断点恢复、已有检查
  和快照变化。两题均能在最终质量检查之前收到新增回归诊断。
- [ ] GPT 候选在固定同题上实现更多独立完整交付，无新增功能回退或误完成。
  Flash 与 GLM 对照必须单独记账。真实模型测试使用明确的整批累计额度。
