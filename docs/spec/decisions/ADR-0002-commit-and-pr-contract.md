# ADR-0002: 提交/PR/认领契约与门禁口径收敛

- Status: accepted
- Date: 2026-12-08
- Decided by: 项目属主（Gate change，属主批准）
- Supersedes: 无

## Context

旧手写框架的提交标题是 `emoji 中文类型(scope): 结果`，认领以空提交 `claim: #N` 开始，主检出直接
切分支；crafty 托管块声明的是 Conventional Commits、draft-PR 认领、linked worktree 与聚合 `ci` 门禁。
两种契约不能同时作为权威，否则刷新时框架文本与仓库实践互相矛盾。九类 always-mechanise 检查中，
许可证/copyleft 与资产溯源此前没有执行器，也是缺口。

## Decision

1. 提交标题改为 **Conventional Commits**（英文 type/scope token + 中文摘要），正文三段 `## 原因`/`## 影响`/`## 取舍` 保留；
   PR 标题为 `<area>: <中文结果>`，正文使用 crafty 声明行（`Fixes #N`、`Spec change:`、`Evidence:`、
   `Changes a default:`，改可见界面时另写 `视觉影响:`）。
2. 认领改为**先开 draft PR**（正文 `Fixes #N`），取消空提交 `claim: #N`；分支命名、编号最小胜出、72h 接管保留。
3. 作者性改动一律在 linked worktree 完成；主检出只读，`.githooks/pre-commit` 用
   `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- worktree check --hook` 强制。
4. CI 收敛到 crafty lane 形态（fast / agents / pr-declarations / heavy / e2e / 聚合 `ci`），保留既有 DSH runtime
   pin、Playwright 缓存与 27 spec 全量逻辑；聚合 `ci` 成为唯一必需检查（过渡期保留 `verify` 兼任，属主切换）。
5. 2.0 工作流启用，但 `risk.auto_merge.enabled=false`：确定性 gate 只留 `crafty:merge-request` 问题，
   合并由属主手动执行（保留「agent 永不合并」）。
6. 新增 `node tools/xtask.mjs licences`（pnpm 的 licenses list --json，拒绝 GPL/AGPL/SSPL 等 copyleft）与
   `ATTRIBUTION.md`，补齐许可证与资产溯源两条九类规则。
7. `xtask skills` 的上限改从 `.crafty.json caps` 读取（字符口径，对齐 crafty 9000/5000/16000）；
   `xtask docs` 的路径与 ROADMAP 章节跟随迁移；RFC 索引检查随 RFC 归档退役。

## Consequences

- 现在必须：所有新提交满足 Conventional Commits 与三段正文；PR 正文含声明行；作者在 linked worktree 提交。
- 现在不允许：emoji 中文类型标题、空提交认领、主检出直接提交、放宽期望值换绿。
- 需要跟进：属主切换 ruleset 必需检查到 `ci`；`gh workflow disable agent.yml` 直到自托管 runner 就绪；
  旧标签 `in progress`/`ready to merge` 退役。

## Enforced by

`node tools/xtask.mjs policy` + `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check commit`（标题/正文）+
`cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- worktree check --hook`（checkout 隔离）+
`node tools/xtask.mjs licences`（许可证）+.github/workflows/ci.yml 的聚合 `ci`。

## Reasoning

为什么这样收敛、否掉了哪些方案、代价是什么 → `docs/reference/why/0002-commit-contract.md`
