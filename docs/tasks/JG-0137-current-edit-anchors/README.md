# JG-0137 识别待创建回归文件并补全编译修复锚点

[任务索引](../README.md) · [上轮实测](../JG-0136-output-limit-retry/README.md)

## 背景与验收

GPT 在两次接线请求中读取了登记但尚未创建的回归文件，失败使其余批次操作跳过。Flash 在被限制到编译诊断附近时提交了仍保留缺失引用的补丁。GLM 通过智谱端点的观察运行也出现了对未创建回归文件的重复读取。 [上轮 GPT 回执](../JG-0136-output-limit-retry/evidence/official/openai-events/receipt.json) · [上轮 Flash 回执](../JG-0136-output-limit-retry/evidence/official/deepseek-search/receipt.json)

- [x] 从当前工作区确认单个登记回归路径是否缺失。接线阶段标记待创建，并把它排除在当前编辑和读取候选中。
- [x] 无签名前缀约束的普通工具批次跳过已确认不存在的文件读取，保留能执行的请求，以及在创建操作后的读取。
- [x] 对单文件缺失名称编译失败，按工具余量读取模块头。只允许用与报错调用处相同版本的模块锚点编辑，并在写入后重新编译。
- [x] 在同一构建和独立评分规则下记录 GPT、Flash、GLM 续作结果。三模型冷启动的完整交付仍另行验证。

## 实现

每轮从工作区执行器核对登记后的单个待交付路径，路径存在性只作用于当前快照。CLI 接线提示和工具候选把确认缺失的回归文件留给后续创建阶段，保留针对现有源码的操作。普通工具批次只跳过在可能创建该路径的操作之前的重复读取。签名前缀的批次保留原生对话需要的顺序与调用标识。

Flash 的缺失名称修复同时保留调用和模块级插入位置。额外读取受现有审核预算约束。模块锚点的路径和摘要必须与编译调用处的读取一致，模型仍用同一个版本 ID 提交一个批次的精确替换。写入后执行已登记编译和行为验证。

写后行为修复优先从编辑所用版本定位旧锚点。主读取未覆盖该锚点时，查找同一路径、同一摘要的其他读取，要求定位到唯一行。下一轮读取的范围覆盖本次插入区间，保持工具和输出预算边界。

## 验证

在隔离的历史检查点回放脚本提供的编辑。GPT 批次里故意加入了缺失文件读取，运行时保留了两次编辑，行为和质量检查均通过。Flash 用模块锚点插入 helper 和常量，编译和行为均通过。两个历史检查点均已恢复。 [回放结果](evidence/replay.json) · [回放脚本](evidence/replay.py)

第二个回放基于真实 Flash 补丁，定位新插入的完整 helper，输入预制的行为修复，登记行为检查通过。最终代码通过格式、严格 Clippy、228 项 Rust 测试、离线评估 20/20、写后恢复 4/4，以及签名 Messages 恢复回放。 [行为修复回放](evidence/behavior-replay.json) · [离线评估](evidence/offline.json) · [签名恢复](evidence/recovery.json)

## 同一构建的官方续作

沿用冻结题面和验收器。GPT、Flash 和 GLM 的完整独立验收均未通过。桌面分数继续沿用原冻结结果。 [检查点和构建清单](evidence/official-plan.json) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

| 模型 | 实报 token | 观察 |
| --- | ---: | --- |
| GPT-6.2 Sol | 11,452 | 三轮都没有再请求尚未创建的回归文件，但继续扩大对现有源码的读取，没有写入。 |
| DeepSeek Flash | 14,256 | 第一轮达到输出上限。直接编辑重试在模块头插入了定义，登记编译通过。公开行为仍因预览超过 512 字节失败，随后行为修复请求也达到输出上限。 |
| GLM-5.4 | 8,731 | 从相同缺失文件的检查点恢复后，停在一个精确的只读 `grep` 请求。放行该命令后，精确命令和两次源码读取执行成功，随后触及输入预留。两次均无写入。 |

[GPT 回执](evidence/official/openai-events/receipt.json) · [Flash 回执](evidence/official/deepseek-search/receipt.json) · [GLM 初次回执](evidence/official/glm-search/receipt.json) · [GLM 命令放行回执](evidence/official/glm-exact-approval/receipt.json)

GLM 的正式请求由本地观察程序原样转发给智谱端点。通用防护前的 5,398 token 对照重现了缺失读取。通用防护后的三次响应和对照的两次响应都只有工具块，本轮未复现前一轮的 thinking 块问题。观察记录仅包含事件类型、输出原因和用量字段。 [改前对照](evidence/before-generic-guard/glm-search/receipt.json) · [改前协议记录](evidence/before-generic-guard/glm-search/wire.json) · [改后协议记录](evidence/official/glm-exact-approval/wire.json)

## Flash 行为修复续作

后续构建在刚才真实的 Flash 补丁上再运行一次，实报 **7,544 token**。两个模型输出均进入工作区。第一次编辑后，登记编译通过，公开行为仍失败。第二次编辑后，公开行为通过。运行预算还剩 5,456 token，下一阶段的输入估算和输出预留合计 5,732 token。 [续作回执](evidence/behavior-official/deepseek-search/receipt.json)

完整独立评分在交付范围门槛失败。另在同一真实补丁上逐项运行原评分器的检查，确认公开行为与编译通过，多字节预览的保留用例失败，格式、严格质量和新增回归也未通过。保留用例仍作为独立验收依据。 [逐项验收](evidence/flash-component-checks.json) · [完整评分](evidence/behavior-official/deepseek-search/grade.json)

本任务所有实际调用共实报 **47,381 token**，GPT 11,452、Flash 21,800、GLM 14,129。下一轮要验证三处变化是否转化为可交付补丁。GPT 重点复用明确请求过的版本和范围，Flash 继续补齐 UTF-8 边界和工程验收，GLM 需要降低兼容端点的输入估算偏差。

接线补读、Flash 回归预算和 GLM 实测校准见 [JG-0138](../JG-0138-retained-delivery-evidence/README.md)。
