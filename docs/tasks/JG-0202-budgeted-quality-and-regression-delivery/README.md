# JG-0202 预算收紧时交付质量修复和回归

[任务索引](../README.md)

## 背景与原因

[JG-0201](../JG-0201-ground-cross-layer-behavior-repair/README.md) 的 Flash 补丁通过
原题公开和独立行为检查。严格 Clippy 发现调用参数超限，规定的集成回归还缺失。
终态时余额 3,346 token，下一条请求的输入估算和输出预留之和超过余额。

## 目标与验收

- [ ] 用当前补丁和实际用量复盘实现、回归、校验及终审的预算消耗，找出可以提前保留的额度。
- [ ] 离线重放预算不足处，保留调用方、定义、当前验证证据及待交付回归的可执行信息。
- [ ] 复用固定题目、权限与独立验收，验证源代码质量、可运行回归和真实终态。

## 过程与取舍

以 [行为已通过的运行账本](../JG-0201-ground-cross-layer-behavior-repair/evidence/with-invocation/deepseek-events/events.jsonl)
和 [独立检查](../JG-0201-ground-cross-layer-behavior-repair/evidence/independent-diagnostics.json) 为起点。
保留原桌面成绩、独立评分范围与任务预算。

## 验证与结果
