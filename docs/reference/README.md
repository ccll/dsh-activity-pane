# 解释文档（docs/reference）

本目录是**描述性**的：解释、手册、发布说明、设计理由、审计记录、从代码生成的事实视图。它**永不**
约束实现——和 `docs/spec/` 或代码冲突时，本目录已经过期，请修它或标 `status: stale`。

## 三类读者

| 你是 | 从哪开始 |
|---|---|
| 想知道「为什么这么定」 | `why/`（一条选择一篇，append-only） |
| 想知道「怎么用/怎么装/怎么做」 | `guides/`（用户手册、运维 runbook） |
| 想看某次验证到底跑了什么 | `receipts/`（冻结回执） |

## 目录

| 目录 | 放什么 | 读者 | 怎么变旧 |
|---|---|---|---|
| `why/` | 一个非显然选择的理由：被否方案、接受的代价 | 未来的维护者、决策人 | 新决定追加一篇，旧篇保留为历史 |
| `guides/` | 使用/安装/运维 runbook、故障排查；`host-setup.md` 与 `agent-runtime.md` 是框架生成的 | 用户、运维、贡献者 | 发布时更新；流程变了就标 `stale` |
| `receipts/` | 冻结的验证回执，文件名带日期，写一次不再改；重复验证写新回执并引用旧的 | 运维、审计 | 只增不改 |
| `archive/` | 已退役治理系统的历史（AgentMap 决策、worklog、SolidCraft RFC），只读，有 provenance 索引 | 审计、未来维护者 | 永不改写 |

`changes/`、`audits/`、`releases/`、`generated/` 等目录在出现第一篇真实文档时才创建，不预置空目录。

## 文件索引

| 文件 | 一句话 |
|---|---|
| [`why/0001-crafty-framework-upgrade.md`](why/0001-crafty-framework-upgrade.md) | 为什么升级到 crafty，保留/放弃/回滚了什么 |
| [`why/0002-commit-contract.md`](why/0002-commit-contract.md) | 为什么收敛提交/PR/认领契约，代价是什么 |
| [`why/client-bundle.md`](why/client-bundle.md) | bundle 拼接、原子写盘、字节一致性门禁的实现与理由 |
| [`why/density-tiers.md`](why/density-tiers.md) | 三档呈现、几何常量与滚动锚的完整表格与实现细节 |
| [`why/host-compat.md`](why/host-compat.md) | 两代宿主的会话面/布局面/移动壳层差异与补丁点 |
| [`why/host-persistence.md`](why/host-persistence.md) | ack/回合统计的存储域、事件登记、HTTP/SSE 与串行化 |
| [`why/jobs-roster.md`](why/jobs-roster.md) | 后台任务 roster 订阅、差集同步、数量注与子卡 |
| [`why/resume.md`](why/resume.md) | 三条恢复通道、宿主回填、失败语义与测试接缝 |
| [`guides/host-setup.md`](guides/host-setup.md) | 主机一次设置：标签、ruleset、权限、轮换与回滚（framework，刷新重渲染） |
| [`guides/agent-runtime.md`](guides/agent-runtime.md) | agent 运行时：角色、runner/image、provider/model、secret 与验证（framework） |
| [`receipts/2026-11-16-t193-020-layout.md`](receipts/2026-11-16-t193-020-layout.md) | 0.2.0-rc.2 布局回执（冻结） |
| [`receipts/2026-11-16-t193-022-layout.md`](receipts/2026-11-16-t193-022-layout.md) | 0.2.2-rc.1 全局面板布局回执（冻结） |
| [`receipts/2026-12-13-session-status.md`](receipts/2026-12-13-session-status.md) | 0.2 与 0.3 会话状态挂载验证（冻结） |

## Front matter 规则

除历史外，每份文件开头必须是：

```yaml
---
status: current | draft | stale | archive
audience: users | contributors | operators | customers
verified: <commit-sha> <YYYY-MM-DD>
source: docs/spec/…, src/…
---
```

`verified` 是“最后一次对着现实核对”的提交；更新它意味着你真的核对过。`stale` 表示已知过期但保留，
不阻塞门禁。生成文档用 `generated_by: <命令>` 取代 `verified`，并且不手改。变更记录与回执用
`scope/status/date` 与 `date/status: frozen` 自带头生命周期字段，不走这条规则。

## 规则

- 新加/改名/删除一份 reference 文档时，同一提交更新本索引；索引缺文件会被 `crafty check` 报出。
- 本目录**不写新约束**：出现「agent 必须……」的句子就说明它属于 `docs/spec/`。
- 历史（`archive/`、回执）只增不改；`why/` 的旧篇保留并在新篇里 `取代:` 链接。
