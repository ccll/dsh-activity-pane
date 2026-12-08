---
status: current
audience: contributors
verified: 6cc8b2a4466ee63445e555eafc99a42f18d58480 2026-12-08
source: docs/spec/decisions/ADR-0001-upgrade-to-crafty.md
---
# 0001：为什么升级到 crafty，而不是继续手写或整仓替换

## 决定

把本仓库的手写 SolidCraft 风格框架**升级**（crafty `mode: upgrade`）到 crafty：手写内容保留为项目
内容并收敛到 crafty 布局；产品代码零改动；既有 xtask 门禁不重写，继续作为 `checks.fast`/`checks.full`。
见 `docs/spec/decisions/ADR-0001-upgrade-to-crafty.md`。

## 被否的方案

- **继续手写（不采用 crafty）**：这套框架已经自洽，但框架演进（2.0 工作流、模板技能、refresh 协议、
  漂移检查）要自己维护；每次改规则都要同时改 AGENTS、技能、xtask 与文档四处，长期看是负债。
- **`extend`（旧体系保持权威，crafty 只补缺件）**：crafty 的 AGENTS 托管块会声明 crafty 契约（Conventional
  Commits、worktree、聚合 `ci`、stage 机），与旧 emoji 提交/claim 空提交/主检出提交直接矛盾；
  两套权威并存，刷新时必然互相打脸。`extend` 只适合旧体系与 crafty 契约不冲突的项目。
- **`replace`（正式退役旧框架）**：会额外要求退役记录、旧入口拆除与 parity 证明；但旧框架与本仓库
  同族且门禁全绿，产品规则大量仍然有效。升级已能保留这些内容，replace 的仪式成本没有对应收益。
- **只出报告不改仓库**：用户明确要开始迁移，不是只要评估。

## 保留下来的东西（为什么升级不是推倒重来）

- `tools/xtask.mjs` 的 11 个子命令与 38 项快检断言：仍然是项目执行器，`checks.fast` 原样调用。
- 16 个项目技能（`dap-*`）：触发与陷阱都是本项目独有的，保留为项目内容；仅 3 个与 crafty 模板同名的
  技能改名（`dap-pr-format`/`dap-ci-watch`/`dap-npm-release`），内容不删。
- 认领协议、分支命名、最小 PR 胜出、72h 接管、三段提交正文、只减清单、人工验收与回执：原样保留。
- 产品文档：`architecture`、`glossary`、`roadmap`、`compatibility`、`design`、`decisions`、`rfcs` 的内容
  全部落地到新树或归档，没有删除。

## 放弃的东西（明确的代价）

- emoji 中文提交标题与空提交认领：与 crafty 的托管契约冲突，停用（历史提交不受影响）。
- 主检出直接切分支作者的旧习惯：改为 linked worktree；钩子会拒绝主检出提交。
- 文档原地布局：原 docs/design、docs/decisions、docs/rfcs 等目录拆入两棵树，历史进归档目录。
- `xtask skills` 的 3600 字节/5600 字节上限：改为读 `.crafty.json caps`，否则 crafty 模板技能装不进来。

## 风险与回滚

- 风险：CI 必需检查从 `verify` 切到聚合 `ci` 的窗口（过渡期保留 `verify` 别名）；agent 运行时事实
  （runner/image/secret）未配置前 2.0 agent 作业不可用；42 个技能的路由与 catalog 预算需要实测。
- 回滚：迁移是一个 `chore/agent-framework` 分支上的提交序列；不推送前不改变任何远端状态。ADR-0002
  的契约变更可用新 ADR 取代；旧历史在归档目录与 Git 历史里，不会丢。
