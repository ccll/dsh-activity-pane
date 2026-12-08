---
name: dap-contributing
description: "Use when 第一次为本仓库改代码、准备认领或开 PR 时。"
---

# dap-contributing

本技能管从认领到合并的流程边界。人读的完整指南在 `CONTRIBUTING.md`，agent 的通用流程在
`dap-ship-change` / `dap-file-pr`；本文件是本仓库特有约定的入口摘要。

- 工作单元是 GitHub issue；认领＝先开一个 **draft PR**（正文 `Fixes #N`），没有空提交 `claim: #N`。
- 从 `origin/main` 拉分支，命名 `claim/<issue>-<slug>`；同一 issue 下编号最小的开放 PR 胜出，
  后来者关自己的 PR 并在评论说明；72 小时无推送可留言接管（见 `dap-takeover`）。
- 作者性改动在 linked worktree 完成：主检出运行
  `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- worktree open --slug <slug>`，进入打印路径；
  主检出保持 `main` 只读，钩子会拒绝主检出提交。
- 提交标题 Conventional Commits（英文 type/scope + 中文摘要），正文三段 `## 原因`/`## 影响`/`## 取舍`；
  PR 标题 `<area>: <中文结果>`，正文用 crafty 声明行（见 `dap-pr-format`）。
- agent 永不合并；合并由项目属主执行 `gh pr merge --squash --match-head-commit`。2.0 gate 只留
  `crafty:merge-request` 评论与原因（`auto_merge.enabled=false`）。
- 合并门禁：PR 非 draft、聚合 `ci` 绿、评审线程已解决、与主干同步；`approved-for-ci` 由维护者按需添加。
- 格式裁决是 `node tools/xtask.mjs policy` + `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check commit`；
  权威门禁是 `node tools/xtask.mjs ci` 与 `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check`，文字冲突以命令为准。
- 一个 issue 一个话题；拆开比堆在一起便宜。
- 项目做什么、到哪了看 `ROADMAP.md`；现在怎么实现看 `docs/spec/architecture.md`；为什么这样定看
  `docs/reference/why/` 与 `docs/spec/decisions/`。
