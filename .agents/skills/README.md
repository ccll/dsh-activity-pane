# 技能目录

一行一个技能：`[文件夹](文件夹/SKILL.md)` + 何时读。路由表在仓库根 `AGENTS.md`，两边必须一一对应；
本文件是给人浏览的索引，不写正文。任务触发时只读对应的一份（`load_sets` 保证一次任务 1–3 份）。

| 技能 | 何时读 |
|---|---|
| [dap-architecture](dap-architecture/SKILL.md) | 放置一次改动、新增模块或判断它属于哪一层 |
| [dap-testing](dap-testing/SKILL.md) | 写或改测试、决定用什么判据证明一次改动 |
| [dap-ship-change](dap-ship-change/SKILL.md) | 把一个改动作到最后，没人看着也要给出合并决策 |
| [dap-file-pr](dap-file-pr/SKILL.md) | 开或更新 PR：标题、正文、声明行、证据 |
| [dap-babysit-pr](dap-babysit-pr/SKILL.md) | 推送之后：CI 红、评审意见、冲突 |
| [dap-repro-first](dap-repro-first/SKILL.md) | 用户报告的 bug：先复现，再修 |
| [dap-harden](dap-harden/SKILL.md) | 一条规则没有执行器，或 judge 规则可以升级成 check |
| [dap-ledger](dap-ledger/SKILL.md) | 只减清单/已知失败/隔离清单或基线要变 |
| [dap-contract-change](dap-contract-change/SKILL.md) | 改存储格式、wire 协议、公开 API 或 schema |
| [dap-evidence](dap-evidence/SKILL.md) | 一次改动需要可见或可测量的证据 |
| [dap-release](dap-release/SKILL.md) | 切版本、发版与发布 npm 包 |
| [dap-framework-audit](dap-framework-audit/SKILL.md) | 季度/发版前体检框架本身（规则、文档、决策、覆盖、技能预算） |
| [dap-skill-author](dap-skill-author/SKILL.md) | 把重复出现的工作沉淀成项目技能 |
| [dap-docs](dap-docs/SKILL.md) | 新增或修改项目文档：spec、reference、索引 |
| [dap-decision](dap-decision/SKILL.md) | 记录一条会被反复争论的决策 |
| [dap-coordinate](dap-coordinate/SKILL.md) | 把工作拆给多个 agent 或会话 |
| [dap-dependency-and-assets](dap-dependency-and-assets/SKILL.md) | 新增依赖、资产或 vendored 代码 |
| [dap-data-safety](dap-data-safety/SKILL.md) | 写用户数据、崩溃恢复或 save/load 格式 |
| [dap-work-units](dap-work-units/SKILL.md) | 100+ 单元的机械分解 |
| [dap-change-record](dap-change-record/SKILL.md) | 生产/宿主/服务变更需要留下可追溯记录 |
| [planner](planner/SKILL.md) | 为 issue 写计划评论 |
| [reviewer](reviewer/SKILL.md) | 评审计划或代码 diff |
| [implementer](implementer/SKILL.md) | 在 draft PR 里实现已批准的计划 |
| [verifier](verifier/SKILL.md) | 独立验证一个 PR head |
| [integrator](integrator/SKILL.md) | 合并前汇总集成证据 |
| [researcher](researcher/SKILL.md) | 只读调研一个问题 |
| [dap-contributing](dap-contributing/SKILL.md) | 第一次为本仓库改代码、准备开 PR |
| [dap-pr-format](dap-pr-format/SKILL.md) | 补齐本仓库 PR 标题/正文/截图格式的具体细节 |
| [dap-ci-watch](dap-ci-watch/SKILL.md) | 盯本仓库 CI 的具体命令、重跑与失败定位 |
| [dap-full-stop](dap-full-stop/SKILL.md) | 收口一个 PR：什么算完成、留给属主什么 |
| [dap-takeover](dap-takeover/SKILL.md) | 别人认领的 PR 超过 72 小时没有推送、需要接管 |
| [dap-host-compat](dap-host-compat/SKILL.md) | 宿主侧或壳层相关改动、宿主升级 |
| [dap-client-bundle](dap-client-bundle/SKILL.md) | 改了 `src/` 客户端源码、要重建或校验 bundle |
| [dap-e2e](dap-e2e/SKILL.md) | 加改或调试 e2e spec |
| [dap-unit-checks](dap-unit-checks/SKILL.md) | 加改 `scripts/check.mjs` 的单元与契约断言 |
| [dap-ui](dap-ui/SKILL.md) | 布局、档位、抽屉、开关落位、样式 |
| [dap-performance](dap-performance/SKILL.md) | 渲染、折叠、派生或时钟路径 |
| [dap-resume](dap-resume/SKILL.md) | 断流恢复、回填、完成同步 |
| [dap-jobs](dap-jobs/SKILL.md) | 后台任务订阅与徽标 |
| [dap-npm-release](dap-npm-release/SKILL.md) | npm 版本号、tag、发布物与 OIDC 作业 |
| [dap-tests](dap-tests/SKILL.md) | 加改测试、更新 golden、动只减清单 |
| [dap-acceptance](dap-acceptance/SKILL.md) | 人工验收、写运行回执 |
