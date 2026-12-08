# SolidCraft 风格手写工作流归档（只读）

这里存放被 crafty 升级取代的手写框架决定与索引，**只读**，不作为规则来源。

- 归档日期：2026-12-08
- 取代者：crafty 框架（`docs/spec/decisions/ADR-0001-upgrade-to-crafty.md`、`ADR-0002-commit-and-pr-contract.md`）
- 说明：本目录的 RFC 是 SolidCraft 风格手写工作流生效期的决定；其中仍然有效的内容已收敛为
  ADR-0002 与 `docs/spec/workflow.md`，其余作为历史保留。

## Provenance 索引

| 旧编号 | 现在的位置 |
|---|---|
| RFC-0001「以 SolidCraft 工作流取代 AgentMap」 | `docs/spec/decisions/ADR-0001-upgrade-to-crafty.md`（做法被 crafty 升级取代）+ AgentMap 归档 `docs/reference/archive/agentmap/` |
| RFC-0002「main 改为 PR 门禁」 | 当前门禁契约：`docs/spec/workflow.md` + `.crafty.json` ruleset/provision 计划（必需 PR + 聚合 `ci`） |
| RFC 索引与写法 | 本目录 `index.md`；新决定写 `docs/spec/decisions/` |

## 内容

- `0001-replace-agentmap-with-solidcraft-workflow.md`、`0002-pr-only-main-gating.md`：原文。
- `index.md`：原 RFC 索引与写法。

## 维护规则

- 永不改写；新决定进 `docs/spec/decisions/`。
