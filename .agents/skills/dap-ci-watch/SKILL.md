---
name: dap-ci-watch
description: "Use when 盯本仓库 CI、定位失败 job 或决定要不要重跑时。"
---

# dap-ci-watch

本技能补 crafty 通用 PR 观察流程（`dap-babysit-pr`）之外、本仓库特有的 CI 细节。通用步骤读 `dap-babysit-pr`。

- 先看门禁：`gh pr checks`（或 `gh pr checks --watch`）；红就先读日志，不要先重跑碰运气。
- 本地复跑同一条权威门禁：`node tools/xtask.mjs ci --fast`（编辑循环）/ `node tools/xtask.mjs ci`（全量）。
- CI 定义在 `.github/workflows/ci.yml`，lane：`pr-declarations`（声明行/提交/分支拓扑）、`agents`（crafty 漂移）、
  `fast`（快检）、`e2e`（27 spec）、`heavy`（main push / dispatch 的全量）；聚合 `ci` 是唯一必需检查，
  过渡期 `verify` 别名兼任。`.github/workflows/pr-checks.yml` 管分支命名与「同 issue 编号最小 PR 胜出」。
- 本仓库的 e2e 在 ready PR 即跑（比 crafty 默认的 gate 标签更严），不要声称必须加 `approved-for-ci` 才跑 e2e；
  该标签仍是维护者对重活的放行开关，由属主添加。
- e2e 失败先看 `e2e/fail-*.png`：整页白屏按环境资源耗尽处理，断言失败才改判据（见 `dap-e2e`）。
- 评审意见逐条回复并解决；未解决线程是合并门禁，不是建议。
- 推送成败以 git 退出码为准；管道会掩码退出码，SIGPIPE（141）即传输中断。
- 只重跑 runner failure 取消的 job；不对未变提交重跑。改完追加新提交并推送，不 force-push。
- 与主干同步：`git fetch origin` 后 `git rebase origin/main`，再跑一次权威门禁。
- 全绿后交给 `dap-ship-change` 的合并决策：本仓库 `auto_merge.enabled=false`，gate 会留下
  `crafty:merge-request` 评论与原因，属主手动合并（`gh pr merge --squash --match-head-commit`）。
