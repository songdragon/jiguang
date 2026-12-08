# ZCode 独立评审

2026-12-08 · GLM-5.4 高 · 桌面吉光项目内的长任务设计独立评审会话。
下文转录会话最终答复，调整 Markdown 排版。 [共用输入](review-input.md)

## 1. 缺陷

① **“有效”无定义（已复现）**。真执行+退出 0 ≠ 行为证据，模型又能改测试、登记检查，验收自指（推断）。后果：0 用例通过仍 Completed。
② **终态缺不变量**。A 逐项修补，未要求终态附未决清单（检查结果快照==最终快照、未投递诊断=0、副作用已对账），否则只能 Incomplete。冻结会换形态复现（推断）。
③ **归因不足**。9→12 混杂“诊断必达”与“裁剪”（推断），77% 仅本地估算；每模型 1 次、无判定规则。中途裁剪令前缀缓存失效，费用准入下未必省（推断）。

## 2. 架构

A 的账本 + B 的最小循环 + 独立验证器作唯一出口；Core 不派发，只门禁。

- ledger（Core）：读回执、写意图（预存哈希）/结果、命令计数、检查结果（快照 id+红证据）、诊断投递回执；快照=工作树哈希。
- gate（Core）：继续 / Incomplete（原因+未决清单）/ Completed。
- verifier（Platform）：干净检出跑调用方验收，测试文件复位基线。
- context：稳定前缀+原生追加；裁剪时注入账本生成的事实摘要（已读/已跑/已否决）。

顺序：意图落盘→执行→结果落盘→门禁→未决诊断必进下一请求→…→验证最终快照。Completed 当且仅当：验收复位后通过、测试类 passed>0、有红证据（基线失败，纯重构由调用方豁免）、未投递诊断=0。对账：现哈希==意图哈希即生效，否则未执行；命令未知交模型不重放。停滞=同一诊断指纹连续 k 次。

优于 A：决策面缩为能否终止，可穷举；优于 B：诊断必达、可恢复；优于 C：无阶段损耗与伪独立。更差：慢测试或依赖本地环境的验收多跑一次；需改测试或不可自动验收的任务易被判 Incomplete；更依赖模型主动验证。

## 3. 离线验收

先做①②，用临时 Git 仓库+三协议 Fake。

- 假完成门禁：负对照 a 全 #[ignore] 且退出 0→须 Incomplete；b 基线+仅测试补丁→验收须失败，否则无区分力；c 通过后再写 1 字节→旧结果失效。正对照红→绿→Completed。再删实现 hunk 变异 20 个，Completed 须为 0。不符即重写规格。
- 必达+消融：注入格式失败后模型称完成：须不判 Completed、下一请求含诊断、预算先尽则带未决清单；负对照无失败时请求数不增。{裁剪,必达} 2×2：关裁剪也走完则 77% 非原因。
- 预算：重放 ≥60 轮合成轨迹，Σ实际用量≤预算，缺用量即停发。

需真实数据：缓存写溢价/TTL/分词误差、轮数分布、A/B 配对符号检验，不显著默认 B、pass^k。

## 4. 出处

[SWE-bench harness](https://github.com/SWE-bench/SWE-bench)（测试复位、FAIL_TO_PASS） · [Claude Code Stop 钩子](https://code.claude.com/docs/en/hooks) · [Anthropic Prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching) · [Context editing](https://platform.claude.com/docs/en/build-with-claude/context-editing) · [OpenAI Prompt caching](https://developers.openai.com/api/docs/guides/prompt-caching) · [Aider](https://github.com/Aider-AI/aider) --architect、--lint-and-test。
