# JG-0178 落实搜索终审的回归修复

[任务索引](../README.md) · [统一搜索对照](../JG-0177-scoped-regression-and-search-matrix/README.md)

## 目标与验收

- [x] 验证 GPT 终审记录的两个回归缺口，限于指定测试完成修补。在相同实现上对比故障注入前后的回归，独立验收和机器终审均通过。
- [x] 从 Flash 已收到源码但暂停的工作区继续。保持同一快照、源码和版本验证，记录新请求是否落盘，以及后续行为检查能否通过。
- [x] 在修复请求中保留实际 CLI 事件字段，复验 GLM 对已确认诊断的编辑。记录任何工具参数校验或验收失败。
- [ ] Flash 和 GLM 搜索候选的行为或回归缺口仍待关闭。三模型分页冷启动与桌面基准的统一对照仍待完成。

## GPT-6.2 Sol

上一轮只读机器审查记录了两个缺口。旧测试去掉预览开头的空格，且同一行只放一个匹配。使用原候选补丁注入这两个故障，旧测试均通过。输入预留允许同任务的受限回归修复在缺少专门的编辑回执时复用相近尺寸的普通请求回执。离线回放在 5,800 token 配额下，旧估算约需 11,830 输入和 950 输出，未发请求。新预留约 3,913 输入，继续只允许修改当前版本的登记回归文件。 [预算回放](evidence/replay.json) · [旧测试的故障验证](evidence/mutations-before/mutation.json)

真实第一次修补用 4,363 token，触及 1,700 的输出上限。加入直接提交短替换的恢复指引后，第二次实报 3,805 token，提交了六处替换并通过五项登记检查。独立验收 6/6，新增回归拒绝了开头多一个空格和使用第二次匹配两个故障。最后对同一补丁进行完整终审，实报 4,327 token，机器结算 `Completed`。独立评分和最终审查都绑定当前补丁。 [新测试的故障验证](evidence/mutations-after/mutation.json) · [补丁](evidence/gpt-search/candidate.diff) · [独立评分](evidence/gpt-search/grade.json) · [连续账本](evidence/gpt-search/events.jsonl)

## DeepSeek Flash

把同版本多个源码范围的授权关系写清后，Flash 在此前停于写入前的冷启动工作区完成第一笔实现，实报 3,204 token。编译通过。公开行为报告长行字面量开头被截掉，补丁在预留省略号空间时将片段起点移过了匹配开头。用这一诊断做第二次定向续作，实报 3,069 token。模型提出的旧文本无法匹配一个连续的当前观测范围，运行时拒绝执行，工作区维持首笔补丁。 [首笔补丁](evidence/flash-search/candidate.diff) · [行为反馈](evidence/flash-search/flash-repair-input.txt) · [工具与验收账本](evidence/flash-search/events.jsonl)

## GLM-5.4

在能够辨认吉光 CLI 事件测试的回归修复请求中，补充了 `tool_started.intent` 和 `tool_finished` 的配对字段。针对隔离重建后仍失败的旧测试提供精确字段反馈。在第一次 3,577 token 的续作中，模型读取了测试的对应范围。第二次实报 4,075 token，补丁参数缺少有效结构，未执行写入。原实现及其公开行为结果保留，回归仍待修复。 [字段反馈](evidence/glm-search/glm-events-input.txt) · [工具账本](evidence/glm-search/events.jsonl)

本轮七次真实调用共 **26,420 token**，其中 GPT 12,495、Flash 6,273、GLM 7,652。继续复用 Antigravity 和 ZCode 的固定输入、可取得的原始输出、补丁和评分。 [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

最终构建通过格式检查、严格 Clippy、270 项 Rust 测试、20 项 Fake 任务和 8 个 Messages 签名前缀场景。四项 Fake 中断均恢复。ZCode 窗口查询为 0，应用里的测试项目尚待界面核对。

[JG-0179](../JG-0179-complete-cold-matrix/README.md) 补齐了固定构建下的分页冷启动，以及分页回归的故障注入对照。
