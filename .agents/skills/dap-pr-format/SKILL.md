---
name: dap-pr-format
description: "Use when 补本仓库 PR 标题、正文声明行与截图格式的具体细节时。"
---

# dap-pr-format

本技能补 crafty 通用 PR 流程（`dap-file-pr`）之外、本仓库特有的格式细节。通用步骤读 `dap-file-pr`。

- 标题 `<area>: <中文结果>`；area 用本仓库真实区域（如 `host`、`ui`、`docs`、`ci`、`e2e`、`release`）。
  不带 issue 号、不带 emoji、不写 WIP；它进入合并后的主干提交。
- 提交标题是 Conventional Commits：`type(scope): 中文摘要`（type 小写英文如 `feat`/`fix`/`docs`/`chore`），
  正文三段 `## 原因`、`## 影响`、`## 取舍`；`pr-declarations` 作业会校验 PR 范围里的提交与 PR 标题。
- 正文必须含机器读取的声明行（原样保留行名）：`Fixes #N`（或 `Refs #N` / `No issue`）、`Spec change: no`
  或 `Spec change: yes — docs/spec/<path>`、`Evidence: <实际跑的命令与结果>`、`Changes a default: no` 或
  `Changes a default: yes — <改了什么>, old behaviour kept behind <设置>`。
- 改了 `src/client.mjs` 或 `.dsh-plugin/client.js`（渲染层）：正文必须附截图（桌面与移动按改动面），
  或写一行 `视觉影响: 无` 并说明为什么没有；`pr_rules.guards` 会按改动路径要求这一行。
- 动 CI/测试/spec/hooks/分支保护时写 `Gate change: yes` 并等属主批准（`owner-approved` 标签）。
- 开 PR 用 `gh pr create --draft --title "<area>: <中文结果>" --body-file <模板文件>`；模板在
  `.github/PULL_REQUEST_TEMPLATE.md`。认领＝先开 draft PR（正文 `Fixes #N`），没有空提交。
- 本地门禁先绿：`node tools/xtask.mjs ci --fast`；改 `src/` 时同一提交重建 `.dsh-plugin/client.js`
  （`pnpm build:client`）。
- 草稿 PR 不跑 CI；标 ready 后跑 fast + agents + pr-declarations + e2e。合并仍由属主执行（见 `dap-full-stop`）。
