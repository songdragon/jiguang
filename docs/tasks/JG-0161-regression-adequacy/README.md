# JG-0161 搜索回归要能发现原始缺陷

[任务索引](../README.md) · [Flash 反例](../JG-0160-rebuild-generated-fixtures/evidence/coverage/original-probe.json) · [GLM 测试失败](../JG-0159-baseline-regression-delivery/README.md#过程与结果) · [冻结桌面基准](../JG-0073-blind-self-development/evidence/desktop-baseline/README.md)

Flash 的五项登记验收和 6/6 固定评分都通过，新增测试在原始行为上仍通过。GLM 的行为检查和编译通过，但两个测试的输入和断言有误。长期优化需要同时避免误放行遗漏行为，以及误拒绝符合需求的实现。

- [ ] 复用 Flash 的最终补丁，让真实新增测试覆盖长行末尾匹配。保持测试经 Fake 调用验证持久结果，确认同一测试在原实现失败、在候选实现通过。
- [ ] 复用 GLM 的编译修复检查点。把两条真实失败的断言和构建样本的源码放进定向修复请求，修正匹配行数与允许的上下文边界，跑全量独立评分。
- [ ] 在相同冻结题面记录完整评分、候选任务终局、反例结果和实报用量。比较仍未覆盖的行为，仅复用已冻结桌面结果。
