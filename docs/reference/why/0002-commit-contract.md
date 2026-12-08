---
status: current
audience: contributors
verified: 6cc8b2a4466ee63445e555eafc99a42f18d58480 2026-12-08
source: docs/spec/decisions/ADR-0002-commit-and-pr-contract.md
---
# 0002：为什么把提交/PR/认领契约与门禁口径收敛到 crafty

## 决定

提交标题改成 Conventional Commits（英文 type/scope token + 中文摘要），PR 使用 crafty 声明行；
取消空提交 `claim: #N`，改先开 draft PR 认领；作者性改动在 linked worktree；CI 收敛到 crafty lane
形态并把聚合 `ci` 设为唯一必需检查；新增许可证门。见 `docs/spec/decisions/ADR-0002-commit-and-pr-contract.md`。

## 被否的方案

- **保留 emoji 中文类型（`🐛 修复(host): …`）**：这是 707 笔历史的既有风格，但 crafty 托管块、
  `check commit`、`pr-declarations` 与合并历史契约都按 Conventional Commits 生成；保留它意味着
  每次 refresh 都要手工对抗框架文本，且 CI 的 commit 门禁必须关掉一半——等于两套契约。
- **保留空提交认领**：空提交 `claim: #N` 没有 Conventional 形状也非中文摘要，会被 crafty `check commit`
  判红；crafty 的认领约定（draft PR 即认领、编号最小胜出）与本仓库规则兼容，直接采纳更省。
- **保留主检出直接提交**：crafty 的 checkout 隔离是为多会话安全设计的；本仓库同时有 claim 分支与
  框架迁移两类工作在跑，主检出切换会互相覆盖。采用 linked worktree 后，主检出保持只读。
- **不新增许可证门**（继续只有 `README` 致谢）：九类 always-mechanise 里许可证/copyleft 没有执行器，
  属于明确缺口；pnpm 的 licenses list --json 已能离线产出依赖许可清单，成本低。
- **顺手启用 auto_merge**：crafty 默认允许低风险 PR 自动合并，但项目硬规则是「agent 永不合并、
  合并由属主执行」；保留该规则，`auto_merge.enabled=false`，gate 只留 `crafty:merge-request` 问题。

## 代价

- 从此以后的提交必须写成 Conventional Commits + 三段正文；历史提交不受影响（`check commit` 只看 PR 范围）。
- 作者要习惯 `cargo run … worktree open --slug <slug>` 进 linked worktree，主检出提交会被钩子拒绝。
- CI 多出 agents/pr-declarations 两个作业（Rust 构建 crate，约 1–2 分钟），换取框架漂移与声明行门禁。
- 旧标签 `in progress`/`ready to merge` 退役、`stage:*` 成为机器状态；迁移窗口内两者短暂共存。

## 回滚

- 契约变更由 ADR 记录：要改回 emoji 格式，写一份新 ADR 取代 ADR-0002，同时改 `xtask policy`、
  `pr-checks.yml`、`check commit` 接线与 AGENTS 托管块；不要只改其中一处。
- CI 必需检查的切换由属主操作 ruleset，可随时改回 `verify` 并恢复旧 job。
