# 固定评估任务

`tasks/cases.py` 定义 20 个 Git 工作区任务，包括 6 个缺陷修复、6 个功能、4 个跨文件修改、4 个恢复场景。14 个标为开发集，6 个标为保留集。每题有固定初始 Git 树、目标、脚本化动作和独立的功能断言。

```sh
cargo build -p jiguang-cli --locked
python3 evals/run.py
python3 evals/run.py --split dev
python3 evals/run.py --split holdout
python3 evals/run.py --case after-write
```

运行器为每题创建临时仓库，把模型脚本和验收程序放在仓库外。CLI 的语法检查和外部功能验收独立运行。恢复场景分别注入意图提交失败、写入后的提交失败、证据过期和命令执行中的 SIGTERM。测试同时检查持久化结果、Git 状态及受影响工具的实际执行次数。

结果包含任务集、初始树、终局、外部验收、恢复、耗时、模型调用数、工具调用数和可观察的 token 用量。Fake Provider 的用量记录为未知。该基线度量本地执行链；真实模型的任务完成率需要单独运行。保留集在同一开发仓库可见，盲测时应把它及独立验收器移到评估环境。

[首轮离线结果](baseline.json)
