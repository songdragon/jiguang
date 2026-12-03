# JG-0169 把已读取的证据转为第一次有效编辑

[任务索引](../README.md) · [冷启动矩阵](../JG-0167-current-cold-matrix/README.md) · [预算续作](../JG-0168-cold-budget-calibration/README.md)

## 背景与验收

重算预算后，GPT 搜索仍重复发出搜索及设计约定读取，Flash 分页把题面中的隔离工作区绝对路径放进了相对路径工具参数。ZCode 的已有建议是按本轮可见的同版本源码判断重复。Antigravity 的已有建议是早跑登记验证并复用同快照结果。GPT 分页已经走完写后格式化和复验，但同任务多运行的回归覆盖缺口仍需修复。 [ZCode 反馈](../JG-0073-blind-self-development/evidence/discussion-zcode.md) · [Antigravity 反馈](../JG-0073-blind-self-development/evidence/desktop-baseline/review-antigravity.txt)

- [x] 用归档的两条首写前失败回放请求。目标源码范围、当前版本、写前失败及项目规则齐备时，保留一次指向明确文件的编辑，并限制重复读取已在请求中的源码。
- [x] 对模型提供易复制的工作区相对路径，保留原题面、版本校验、路径隔离及对缺失源码的合法补读。覆盖绝对路径、越界路径和旧版本的失败场景。
- [ ] 在相同余量用有界真实调用核对是否出现有效首写。先写入已具备证据的局部实现，再用原登记验收推进剩余交付项。
- [x] 从 GPT 分页已通过的补丁继续，要求模型补充同一任务的第二次运行，并在已知分页故障上验证回归能失败。完整冷启动、检查点续作和反例分别计分，复用冻结桌面结果。

## 首写前的请求

GPT 在同版本读取中定位当前断言提到的 Rust 函数。观察到定义和一到三个直接调用点后，按行提取源码，缩小到一个文件的版本化编辑。任务原文、项目规则、当前失败、待建回归及剩余验收仍随请求发出。含糊的定义、已变化的文件或缺失的源码范围依旧走普通发现流程。

Flash 利用已登记的 CLI 行为失败，依次定位参数声明、分发和被调用的实现。此前足够宽的读取也能作为证据。调用者指向题面指定且唯一的外部依赖时，运行时在该文件中定位并读取定义。编辑路径从题面范围内以相对路径列出。局部源码不足时仍可补读，编译、行为和测试由原任务门槛决定。

DeepSeek 官方给 Flash 标注的上下文为 100 万 token。原分页试验每题总上限为 26,000，失败时还剩 7,333。下一轮的本地预估为 7,498 输入和至少 768 输出，吉光在请求发出前终止。这一轮固定剩余量，改变请求内容与分步方式，继续记录预估与服务端实报。 [DeepSeek 官方规格](https://api-docs.deepseek.com/quick_start/pricing/) · [冷启动账本](../JG-0167-current-cold-matrix/evidence/deepseek-events/events.jsonl)

## 离线回放与真实续作

回放从冻结冷启动账本重建隔离工作区。使用真实 Responses 和 Messages 编码器、本地假回复，比较 `038e5f3` 和本轮改动。Flash 回放用公开工具证据重建请求，省略签名推理块的私有引用。基准、候选使用同样归一化处理，真实续作从独立重建的检查点启动。每次只放行一个首写请求。 [脚本](evidence/replay.py) · [保留方案回放](evidence/replay.json) · [单文件实验回放](evidence/replay-staged-cli.json)

| 首写前检查点 | 原请求体 | 新请求体 | 新本地预留（输入 / 输出） |
| --- | ---: | ---: | ---: |
| GPT 搜索 | 14,902 字节 | 9,585 字节 | 9,713 / 2,905 token |
| Flash 分页 | 15,173 字节 | 13,876 字节 | 5,256 / 2,077 token |

| 真实续作 | 实报 token | 结果 |
| --- | ---: | --- |
| [GPT 搜索首写与后续](evidence/gpt-search-warm/events.jsonl) | 2,898 + 4,178 | 首写成功，行为、编译、格式、严格质量通过。后续新增回归漏传必需的 `--verify` 参数，缺少工具说明文件改动。独立评分停在范围检查 |
| [Flash 分页，保留方案](evidence/flash-whole-cli/events.jsonl) | 5,878 | 请求已发送，实报输入 3,792，输出达到 2,086 上限，未写入 |
| [Flash 分页，单文件实验](evidence/flash-staged-thinking/events.jsonl) | 5,291 | 请求缩到 8,453 字节，实报输入 2,313，输出达到 2,978 上限，未写入 |
| [Flash 分页，单文件且显式关闭思考](evidence/flash-staged-direct/events.jsonl) | 2,527 | 输出完成，模型要求更多源码来定位精确编辑，未写入 |

本轮合计实报 30,208 token，其中 GPT 16,512、Flash 13,696。GLM 沿用上轮两题结果。三次 Flash 探针分别从相同公开检查点启动，共用 7,333 的单次预算，因此消耗单独累计。单文件方案限制了可补读的范围，两种思考配置均未首写，生产代码撤回了这项限制。

GPT 分页在旧候选上只补回归测试。第一次修补实报 3,945 token，五项登记检查通过，独立评分 6/6。新测试在同一个任务内创建第二次运行，并能拦住已知的「只返回第一次运行」反例。随后机器审查的首次预算预检消耗 0 token，扩大审查预算后实报 5,491 token，对同一补丁给出 `Completed`。 [修补输入](evidence/gpt-events-warm/repair-input.txt) · [独立评分](evidence/gpt-events-warm/grade.json) · [反例](evidence/gpt-events-warm/mutation.json) · [账本](evidence/gpt-events-warm/events.jsonl)

Antigravity 的两题 2/2、ZCode 的两题 1/2 继续采用原冻结评分。本轮核对四个桌面案例共 16 个归档文件的 SHA-256，也检查了原任务中的 ZCode 清理待办。打开应用时辅助功能仍报告窗口数为 0，无法核对项目路径。续作数据另外保存，三模型冷启动仍按原结果统计。 [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

## 未达成项

GPT 搜索进入首写和回归阶段。建回归后的错误只涉及已登记测试的启动参数，下一轮却估计需要 12,892 输入，再次在吉光本地预算内终止。Flash 仍需要兼顾可编辑的完整源码范围、工具补读和输出预留。先用两份失败账本重建这两种请求，再进行同余量的真实验证。 [后续任务](../JG-0170-edit-ready-and-repair-reservations/README.md)
