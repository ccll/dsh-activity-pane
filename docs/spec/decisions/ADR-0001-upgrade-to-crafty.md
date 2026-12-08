# ADR-0001: 采用 crafty 框架（mode upgrade），手写 SolidCraft 风格治理收敛进来

- Status: accepted
- Date: 2026-12-08
- Decided by: 项目属主（本仓库 owner，claim #19 之外的框架变更）
- Supersedes: 无（取代 RFC-0001 的做法，见 `docs/reference/archive/solidcraft/`）

## Context

本仓库从 AgentMap 迁移到 SolidCraft 风格工作流（RFC-0001）后，长出了一套手写的同族框架：AGENTS.md
路由 + 16 个 `dap-*` 技能 + `tools/xtask.mjs` 门禁 + `.githooks` + 认领协议 + docs 树。它自洽且门禁全绿，
但与 crafty（SolidCraft 的通用化产物）在命名、层拆、托管边界与 2.0 工作流上分叉。继续手写意味着
每次框架演进都要自己维护；crafty 提供受维护的模板、`crafty check` 漂移检查与 refresh 协议。

## Decision

采用 crafty，`mode: upgrade`：手写框架的内容**保留为项目内容**并收敛到 crafty 布局——
`AGENTS.md` 托管块、`docs/spec` + `docs/reference` 两棵树、20 个内容模板技能 + 6 个角色技能、
`tools/crafty/` 工具链、主机基线与 2.0 工作流文件。产品代码（`src/**`、`scripts/**`、`e2e/**`）零改动；
既有可执行门禁不重写：`node tools/xtask.mjs ci --fast` / `ci` 继续作为 `checks.fast` / `checks.full`，
现存的 `xtask` 子命令仍是项目执行器。

旧历史整体归档到 `docs/reference/archive/`（AgentMap 决策 C-001..C-104、worklog、SolidCraft 的 RFC），
只把仍然负载的决定重写为 ADR；归档是只读历史，不再作为规则来源。

## Consequences

- 现在必须：`AGENTS.md` 是唯一路由；`.agents/skills/` 的 framework 技能由 refresh 重渲染；`crafty check`
  是框架漂移门禁，`node tools/xtask.mjs` 是项目门禁；两者都在 CI 的聚合 `ci` 里。
- 现在不允许：在手写框架与 crafty 框架之间各写一半规则；把归档目录当规则来源；手改 framework 文件。
- 需要跟进：属主运行 `crafty provision --apply`（标签 + ruleset 必需检查 `verify → ci`）；agent 运行时
  （runner/image/secret）是 OWNER ACTION；迁移完成重跑 `/crafty` 走 refresh 而不是再次升级。

## Enforced by

`cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check`（router/技能/docs/基线完整性）+
`node tools/xtask.mjs ci --fast`（项目门禁）+ `.crafty.json mode/frameworks` 记录 + 本决策索引完整性。

## Reasoning

为什么升级而不是替换、哪些旧规则保留/升级/丢弃 → `docs/reference/why/0001-crafty-framework-upgrade.md`
