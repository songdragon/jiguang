# JG-0231 第一阶段实现与验收

[设计与 C2 推演](solution-contract.md) · [原 C2 真实结果](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0228-prompt-tool-assembly/results.md)

## 实现

通过 `--profile baseline-v4` 启用。生产默认 Profile 和旧对照入口继续复用原配置。候选复用已有 System Prompt、任务定义和模型协议，再注入面向问题推导的稳定指令。工具层向模型提供 `submit_solution`，成功读取会附含真实运行时执行 ID 的回执，运行时在接收方案时重新校验源码摘要。 [候选配置](../../../crates/jiguang-core/src/profile.rs) · [候选提示词](../../../crates/jiguang-core/src/context/solution_prompt.md) · [工具字段](../../../crates/jiguang-core/src/solution.rs)

核心把一个生效方案和一个当前步骤投影到原有账本。先验证观察目标的覆盖、源码证据、入口和授权，再用无供应商调用 ID 的本地批次派发带步骤绑定的 `plan_change`。连接后的写入先用登记项验证，再执行选定的额外行为检查。精确授权的行为命令用原平台权限和进程执行器，另外记录执行前后快照与用例是否为空。交付时按最终快照检查登记项及方案内的行为检查。 [方案调度](../../../crates/jiguang-core/src/run/solution.rs) · [回执投影](../../../crates/jiguang-core/src/run/solution/state.rs) · [提案验证](../../../crates/jiguang-core/src/run/solution/submission.rs)

编译或断言错误的回执回填模型，同一快照复用失败。局部修复留在活动步骤内，修复后复跑原检查。改变设计时引用失败或新源码回执，并绑定已生效的方案版本和同一观察目标。已完成的前置行为和检查从回执携带到新版本，写入、取消、运行预算和命令授权复用原入口。开发中无需人工批准方案。

## C2 评测方法

冻结清单、题面、源归档、已登记项、命令授权和隐藏裁判沿用原 C2。两条 Fake 续段从真实源码读取开始，分别在第一步注入字段名编译错误，以及在第二步保留会创建状态目录的只读设计错误。每条产生的候选补丁都应用到一个新的禁网冻结基线，由原裁判评估。脚本里的合成 SSE 用量仅用于验证账本和预算，外部请求数为零。 [Fake 入口](../../../evals/paired/replay_c2_solution.py) · [独立评分入口](../../../evals/paired/phase_c_judge.py)

初次离线尝试已确认局部修复和自动复验。随后，原工作区测试的嵌套 Cargo 项目在仓库内的候选路径上尝试向上读取外层 manifest，被已有沙箱拦截。评测入口改用原冻结配置中位于主 Cargo 工作区外的私有根目录，保留同一沙箱、同一命令授权及既有回归。

通过离线验收后，真实调用只允许 `baseline-v4` 在原 C2 上跑一次 GLM-5.4。上限为 ¥12、24 次模型请求、100 次工具、50 分钟、累计 1,080,000 输入及 120,000 输出 token。发送前做预算预留，缺完整回执保留该次预留并停止，超限或越界停止。没有额外探测或补跑。计费以完整回执按智谱官价折算。 [单轮付费入口](../../../evals/paired/phase_c_solution.py) · [智谱 API 定价](https://docs.bigmodel.cn/cn/guide/start/pricing)

## 离线结果

| 路径 | 模型轮次（模拟） | 方案版本 | 循环终态 | 独立行为与质量 |
| --- | ---: | --- | --- | --- |
| 局部编译修复 | 10 | 1 | `Completed` | 11/11。构建、格式、严格 Clippy、工作区回归均通过 |
| 只读边界推翻方案 | 11 | 1 → 2 | `Completed` | 11/11。构建、格式、严格 Clippy、工作区回归均通过 |

局部修复保留算法和修改范围，编译退出码从 101 变为 0，再进入 CLI。第二条路径中，第一次 CLI 编译成功，但公开测试证明预算查询创建了状态目录。吉光接收诊断后允许小范围只读补证。Fake 引用失败检查和真实源码回执修订方案，运行时重新派发 CLI 步骤，原测试复验退出 0。外部模型调用为零。 [两条路径的回合与快照](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0231-problem-to-solution/evidence/c2-offline.json)

候选代码通过 353 项 Rust 测试、30 项离线评测测试、格式检查、严格 Clippy 和 `git diff --check`。

## GLM-5.4 单次真实验收

使用首次两条离线路径都通过的驱动，SHA-256 为 `73b0087674952adfca3e4715fb5a28fce747072dea52d9ff2c661538ea184516`。冻结题、模型、预算、写入限制和独立裁判按上节执行。GLM-5.4 完成 5 次请求，5 次都有完整用量回执。累计输入 25,392 token，输出 270 token，其中缓存读取 5,760 token。按官价折算 **¥0.176136 / ¥12.00**，无未结算预留。Run 用时 26.81 秒，终态 `Failed`，没有方案、写入或验证回执。独立裁判在空补丁关卡结束。 [付费回执、费用及事件](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0231-problem-to-solution/evidence/c2-glm-live.json)

| 回合 | 模型动作与运行时处理 |
| --- | --- |
| 1 | 用缺少 `crates/` 前缀的两个猜测路径列目录，两项均返回空结果 |
| 2 | 列工作区根目录，得到路径。运行时已把这两批目录调用计作两批探索 |
| 3–5 | 模型选择了正确的 Rust 源文件，申请读取第 1–400 行。`read_file` 明示每次可读最多 500 行，方案阶段却在调用前用 120 行限制拒绝整批。三次均被归类为 `invalid_output`，消耗正常的错误恢复轮次，源码一次也没有送到模型 |

这次失败发生在方案推导前。其直接原因是运行时把目录动作计入了探索进度，并给同一个读工具使用了两个不同的合法范围。费用低来自提前停止。相比历史 V1/V2 在第 23 轮生成孤立补丁，本轮没有可以比较的首笔有效修改或写后验证。

## 实测后的修复

方案提交前，合法的只读探索继续使用工具声明的范围。目录或搜索结果用于定位；提示以成功读取的源码回执为依据，引导模型确定方案或说明仍缺的证据。跨文件写入仍先通过方案与 `plan_change` 校验。源码回执 ID 放在独立的任务投影中，工具原始结果保持一致，让既有重复结果检测仍然有效。

回放使用真实运行中保存的 5 个 GLM 响应，加一个本地结束信号。它检查合法读取能否按原请求真正执行。本轮真实结果对应修复前驱动，修复后只进行本地验收。

修复后，5 个归档模型响应触发的 7 次源码读取全部成功，模型回复拒绝数为 0。两条完整 Fake 路径在修复后继续得到 `Completed`，独立行为各为 11/11，构建、格式、严格 Clippy 和回归均通过。最终 Rust workspace 354 项及离线评测 30 项通过。修复版驱动 SHA-256 为 `52d0af0461a30f47f5a6507de80ecb12b6d4cf79556ab5a0a1e7ec41c2f4d0a0`。归档回放和完整 Fake 复验都没有外部模型调用。 [修复后的离线证据](evidence/0231-c2-repaired.json)

[修复版 GLM-5.4 冻结 C2 真实复验](https://github.com/songdragon/jiguang/blob/64eb2815345459a7b7ebbb982eebfc90861a50ea/docs/tasks/JG-0231-problem-to-solution/live-retest.md)
