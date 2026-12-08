# 决策记录（ADR）

一条决策一个文件，编号不复用，永不删除。被取代的记录保留内容并改 `Status: superseded by ADR-NNNN`。
写入标准：一条**未来 agent 会重新争论**的取舍才写；一个模块内部的变量名不写。

| 编号 | 标题 | 状态 | 日期 |
|---|---|---|---|
| [ADR-0001](ADR-0001-upgrade-to-crafty.md) | 采用 crafty 框架（mode upgrade），手写 SolidCraft 风格治理收敛进来 | accepted | 2026-12-08 |
| [ADR-0002](ADR-0002-commit-and-pr-contract.md) | 提交/PR/认领契约与门禁口径收敛（Conventional Commits、worktree、CI lane、许可证门） | accepted | 2026-12-08 |

## 状态

- `proposed`：已写下来讨论，尚未生效，代码可以不遵守；
- `accepted`：生效；与它冲突的代码是 bug；
- `rejected`：讨论过但没采纳，保留理由，避免后人重开；
- `superseded by ADR-NNNN`：被新决策取代。

## 与人类向解释的关系

每条 accepted 决策在 `docs/reference/why/` 里有一份同名说明（为什么这么选、否掉了什么、代价是什么）。
决策文件只写**决定了什么、约束了什么**；理由写在 reference 里，避免规范与解释互相污染。
