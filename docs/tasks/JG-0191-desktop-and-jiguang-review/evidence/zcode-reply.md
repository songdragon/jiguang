**首选：最后一次可负担的请求只允许写入。**

**1 证据**：GPT 续作余额 8,525 最多够两次请求。一次用来搜 `--fake-script`，只得 12 条单行命中；另一次回复仅 38 token，确定不是 `edit_file`（该提示只在非 `edit_file` 时产生，[diagnostic_repair.rs:1441](/Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run/diagnostic_repair.rs)），被拒后零写入。原参数没落账（run.rs:838 只落错误），是哪种调用未知。

**2 改动**：仅剩一次模型请求时，修复视图不再提供同目录检索。`inspection_directory`（diagnostic_repair.rs:365–392）只按剩余工具数和已用次数放行，而 [request.rs:1164](/Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run/request.rs) 的支持补读在只剩一次请求时已撤掉。

**3 保留**：编辑仍过路径、版本号和旧片段校验（同文件 1439、1528 行），可写范围不变。剩两次及以上请求时，照旧允许两次 72 行内的补读；被裁掉的行仍由 [delivery.rs](/Users/songdragon/projects/dragon/agents/coding/jiguang/crates/jiguang-core/src/run/delivery.rs) 的 `selected_read` 补回。

**4 验收**：用现有回放工具重放 GPT 冷启动终态，确认请求不含检索工具且在预留内。下一轮同预算重跑搜索与分页，双模型独立评分，比较末次请求的写入率和回归通过。

**5 缺口**：replay.json、GPT 草稿、assertion.rs 和 compact_delivery_request 正文未读；Flash 收尾请求与分页账本未核对；回放是否含工具列表未核对。该改动对 Flash 的收益、不带检索时编辑是否正确，都没有证据；Flash 撞输出上限的 8,758 token 不属此改动。