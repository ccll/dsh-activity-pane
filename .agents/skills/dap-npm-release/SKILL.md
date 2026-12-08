---
name: dap-npm-release
description: "Use when 改 npm 版本号、tag、发布物或排查 OIDC 发布作业时。"
---

# dap-npm-release

本技能补 crafty 通用发布流程（`dap-release`）之外、本仓库特有的版本/tag/npm 作业细节。通用步骤读 `dap-release`。

- 版本唯一源是 `package.json` 的 `version`；tag 必须是 `v<version>`。
- 发版前先跑 `node tools/xtask.mjs release`（校验版本、tag、发布物完整性），再确认 `node tools/xtask.mjs ci` 全绿。
- `files[]` 必须覆盖实际发布物：`.dsh-plugin`、`src`、`scripts`、`cordis.patch.yml`、`README.md`、`LICENSE`。
- 发布流程：属主打 `v<version>` tag → `.github/workflows/release.yml` 构建 `dist/*.tgz` 与 SHA256SUMS.txt，
  创建 **draft** GitHub release → 属主核验并发布 → `.github/workflows/npm-publish.yml` 在 release published
  时用 OIDC Trusted Publishing 发布 npm（也支持手工带 tag 触发）。
- 发布作业自校验：tag 形如 `vX.Y.Z`、release 已发布、`package.json` 版本等于 tag、发布前检查不改写发布树
  （作业里有 `git diff --exit-code`）。
- 发布走 OIDC（`id-token: write`），不读 `NPM_TOKEN`；不要新增发布 token 或 secret。
- agent 不打 tag、不建 Release、不执行发布；这些是属主动作。
- 宿主兼容矩阵变化时同次更新 `docs/spec/areas/host-compat.md`（`node tools/xtask.mjs docs` 校验）。
- 版本号只增不减；同一天多次发布各自用独立 tag。
