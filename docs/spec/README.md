# 规范文档（docs/spec）

这里放**约束实现**的文档：改代码前必读，有冲突时以这里为准。解释性内容（为什么这样选、使用手册、
宣传材料、审计记录）全部在 `docs/reference/`。

## 权威顺序

1. `decisions/` 中 `Status: accepted` 的决策记录
2. `product.md` 的「范围与不做」——范围内的实现细节可以被推翻，「不做 X」永远优先
3. `areas/*.md` 的领域契约
4. `architecture.md` 的架构与依赖方向
5. `principles.md` 的其余规范条目
6. `docs/reference/` **永不**优先；它和本目录冲突时，它已经过期

## 索引

| 文件 | 回答什么 | 何时必读 | 执行器 |
|---|---|---|---|
| `product.md` | 做什么、给谁、不做什么、验收口径 | 接新需求、判断范围 | judgment + PR `Spec change:` 声明 |
| `architecture.md` | 代码放哪、依赖方向、不变量 | 新增模块、移动代码 | `node tools/xtask.mjs docs` |
| `principles.md` | 全部规范条目（按领域分组） | 不确定时 grep | 每条自带 Enforced by |
| `quality.md` | 什么算完成、测试放哪、证据形式、禁止作弊 | 写测试、开 PR | `node tools/xtask.mjs ci --fast` |
| `coverage.md` | 哪些风险被哪条规则保护、已接受的缺口 | 新增风险面、框架体检 | format check + 季度审计 |
| `glossary.md` | 领域词汇的唯一口径 | 读写卡片/恢复/布局相关文档 | judgment（评审对照实现与 e2e） |
| `workflow.md` | 2.0 阶段/门禁/评论/合并决策契约 | 推进 issue/PR 状态 | `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- workflow` |
| `areas/host-persistence.md` | 宿主侧 ack/回合记账与存储域契约 | 改 `src/host.mjs` 持久化或写回 | `node tools/xtask.mjs unit` |
| `areas/ui.md` | 卡片、两区、等待提醒、档位与视觉优先级 | 改渲染层/样式/档位 | `node tools/xtask.mjs unit` + e2e |
| `areas/resume.md` | 三条恢复通道、回填、订阅生命周期 | 改断流恢复/回填/时钟 | `node tools/xtask.mjs unit` + e2e |
| `areas/jobs-roster.md` | 后台任务 roster 订阅与子卡契约 | 改 `jobs` 订阅或徽标 | `node tools/xtask.mjs unit` |
| `areas/host-compat.md` | 两代宿主矩阵、差异探测点与补丁账 | 动宿主面/壳层适配 | `node tools/xtask.mjs docs` + `node tools/xtask.mjs ratchet` |
| `areas/client-bundle.md` | bundle 生成顺序、字节一致与发布物契约 | 改 `src/` 或构建脚本 | `node tools/xtask.mjs bundle --check` |
| `decisions/` | 已定决策与取代链 | 想推翻现状之前 | 索引完整性检查 |

## 什么够格进这里

- 违反它会让**检查失败**、**用户拿到错误结果**或**破坏对外契约**；
- 能用祈使句写成 1–2 行，agent 读完就知道怎么做；
- 有执行器，或明确标注 `Enforced by: judgment` 并写清谁来判。

事实（某个字段叫什么）→ 本目录；理由（为什么这么定）→ `docs/reference/why/`；状态（做到哪了）
→ issue；教程 → `docs/reference/guides/`（有指南时）。

## 更新纪律

改变行为的提交**在同一个 commit** 更新受影响的规范行；PR 模板的 `Spec change:` 行把这件事
变成可见的声明。本目录文件由 `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check` 检查：必须出现在本索引里、引用路径必须存
在、每份文件至少一行 `Enforced by:` 或在索引里标 `judgment`。

## 规模

单个文件目标 ≤ 250 行；整个目录应当能让人一次读完。超了就拆：拆成两个领域，或把解释挪到
`docs/reference/why/`。
