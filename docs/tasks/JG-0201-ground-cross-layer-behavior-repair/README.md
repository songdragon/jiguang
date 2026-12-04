# JG-0201 按故障证据定位跨层行为修复

[任务索引](../README.md)

## 背景与原因

[JG-0200](../JG-0200-retain-added-dependency-during-repair/README.md) 已使 Flash 使用
正确的依赖名并通过编译。公开检查在无 `--limit` 的路径上返回 SQLite
`datatype mismatch`。当前行为修复以最后编辑的文件定位，导致可用编辑范围仍停在
CLI 调用方。最后一轮预检也因请求估算高于剩余任务预算而停止。

## 目标与验收

- [x] 优先使用已观察的错误位置、调用和版本证据决定编辑范围。
- [x] 有多个同样匹配的错误来源时，交回原有任务执行路径，不把修复锁在误选文件上。
- [x] 按原检查点余额验证公开测试的默认分支，并记录登记与独立验收结果。

## 过程与取舍

用 [真实运行账本](../JG-0200-retain-added-dependency-during-repair/evidence/after/deepseek-events/events.jsonl)
和 [SQLite 原探针](../JG-0199-closeout-reproduction-and-scoped-edit/evidence/flash-scoped-edit/storage-query-check.json)
重放。将调用连接、行为修复和任务终审分别按实际请求观察，沿用原任务和桌面输出。

行为修复仍要求当前编译通过和失败行为检查的有效回执。最近一次编辑的当前版本源码中，
静态错误前缀若与末尾诊断唯一匹配，可定位到产生失败的依赖文件。冲突指纹、不可确认的
命令效果与多文件歧义都使这一定位失效。低工具余额时，已定位的修复可以预留读、改、
复验三步，后续状态继续依据实际验收。发送精简诊断及版本化代码，不将 SQL 修复答案加入题面。
压缩 Python 失败日志时保留栈帧中的函数和调用行，省去重复路径及位置标记。

## 验证与结果

同一输入和补丁从事件 137 恢复。原任务余额 6,475 token 和 7 次工具调用。只调整
错误定位后，离线请求预留 3,444 输入和 3,031 输出。再保留诊断中的调用时，预留
3,549 输入和 2,926 输出，唯一编辑目标仍是 SQLite 文件。
[原余额重放](evidence/original-budget-replay.json)
· [定位后请求](evidence/localized-request.json) · [保留调用的请求](evidence/invocation-request.json)

| 构建与请求 | 新增实报 token | 原公开行为检查 |
| --- | ---: | --- |
| `b2cad27`，定位存储文件 | 2,745 | 失败。Flash 转换了 Run ID，缺省 limit 路径仍报错 |
| `f8cf674`，保留实际调用 | 3,129 | 通过。Flash 给缺省 limit 绑定 `-1` |

第二份补丁也通过独立行为、编译和格式检查。严格质量检查发现
`inspection::status` 有 9 个参数，回归文件尚未交付，所以原评分仍停在范围检查。
预检留下 3,346 token，下一请求估算需要 7,253 输入和 2,048 输出。
已登记 [JG-0202](../JG-0202-budgeted-quality-and-regression-delivery/README.md)。
[初次复验](evidence/localized-only/results.json) · [第二次复验](evidence/with-invocation/results.json)
· [独立检查](evidence/independent-diagnostics.json) · [候选 Clippy](evidence/candidate-quality.log)

两次续作实报共 5,874 token。吉光自身格式检查、严格 Clippy、锁定依赖的全工作区
293 项测试通过。Fake 20/20，恢复 4/4。 [Fake 验收](evidence/fake.json)
