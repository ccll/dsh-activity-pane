# AgentMap 历史归档（只读）

这里存放已被取代的治理系统与历史流水，**只读**：没有 front matter 新鲜度字段，没有 `Enforced by:`，
不参与漂移检查，也不作为规则来源。规则现状在 `docs/spec/`，方向在 `ROADMAP.md`。

- 归档日期：2026-12-08
- 取代者：crafty 框架（`docs/spec/decisions/ADR-0001-upgrade-to-crafty.md`）
- 来源系统：AgentMap（203 个工作单元、103 条产品决策 RATIONALE/C-nnn）与其后的 SolidCraft 风格手写工作流

## Provenance 索引（旧编号 → 现在去哪）

| 旧编号 | 现在的位置 |
|---|---|
| `C-001..C-104`（产品决策） | 本目录 `decisions/` 原样保存；当前做法收敛在 `docs/spec/`（architecture/areas/product）；仍负载的决定见 `docs/spec/decisions/` 与 `docs/reference/why/` |
| `T-001..T-203`（工作单元） | 本目录 `worklog.md` 索引；原文与证据用 `git show <commit>:tasks/T-nnn-*.md` 从 Git 历史取 |
| 归档时点当前真相 | `docs/spec/architecture.md`（现状契约）、`ROADMAP.md`（方向） |
| 无对应新位置的旧决策 | 保留原文，按“已被现状取代”处理；不转写为 ADR（避免虚构当时的理由） |

## 内容

- `decisions/`：AgentMap 时代 103 条决策原文与旧索引（`README.md` 为旧索引，编号即顺序）。
- `worklog.md`：203 个工作单元的索引（编号、日期、类型、风险、标题、收口提交）。

## 维护规则

- 永不改写归档内容；需要更正时在新文档里写“取代/更正”并链接回这里。
- 新决策一律进 `docs/spec/decisions/`，新历史流水进 Git 或 `docs/reference/changes/`，不回填本目录。
