# 参与本仓库

这是 DeepSeek Harness 的 activity-pane 插件：宿主 DSH 通过注入的服务调用它，客户端在 Web 壳层里
渲染会话卡片、事件流与后台任务。**Agent 的入口是 `AGENTS.md`**，不是这份文件；两边冲突时以
`docs/spec/` 与 `node tools/xtask.mjs` / `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check` 的检查为准。

## 先读什么

| 你想 | 读 |
|---|---|
| 让 agent 帮你改代码 | `AGENTS.md` → `.agents/skills/` |
| 项目做什么、到哪了、后面往哪走 | `ROADMAP.md`、`docs/spec/product.md` |
| 现在怎么实现、模块边界在哪 | `docs/spec/architecture.md` 与 `docs/spec/areas/` |
| 某个词到底指什么 | `docs/spec/glossary.md` |
| 两代宿主差在哪、补丁埋在哪 | `docs/spec/areas/host-compat.md`（理由见 `docs/reference/why/host-compat.md`） |
| 当初为什么这么定 | `docs/spec/decisions/` 与 `docs/reference/why/` |
| 某个历史改动做了什么 | `git log` / `git show <commit>`；AgentMap 旧流水在 `docs/reference/archive/agentmap/` |

## 环境

- Node 24、pnpm 11。
- 宿主运行时由 CI 与环境变量 `DSH_RUNTIME_PATH` 提供；本地跑 e2e 前确认 `dsh --version`。
- 安装：`pnpm install --frozen-lockfile`；本地挂载插件：`dsh plugin --profile web add`（会改写 profile，
  只想离线试用时用 `cordis_define` / `cordis_run`）。
- 提交身份必须是真实账号（`git config --local user.name/user.email`）；`xtask policy` 会拒绝占位符身份。

## 工作方式：issue + draft PR + linked worktree

1. 工作单元是 GitHub issue；认领 = 先开一个 **draft PR**（正文 `Fixes #N`），不需要空提交。
2. 分支命名 `claim/<issue>-<slug>`；框架/CI 维护用 `chore/<slug>`；同一 issue 下编号最小的开放 PR 胜出；72 小时无推送可留言接管。
3. 作者性改动在 **linked worktree** 里做：主检出运行
   `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- worktree open --slug <slug>`，进入打印路径工作；
   主检出保持 `main` 且只读，`.githooks/pre-commit` 会拒绝主检出提交。
4. 一个 issue 一个话题，一个 PR 一件事；需要写「和」时拆开。

## 提交约定

- 标题：`type(scope): 中文摘要`（Conventional Commits；type 用小写英文如 `feat`/`fix`/`docs`/`chore`，
  scope 小写字母数字连字符）；标题 ≤100 字符。
- 正文三段：`## 原因`、`## 影响`、`## 取舍`；实现、修正、收口的提交在正文引用 issue 号。
- 门禁会校验 PR 范围内每个非 merge 提交与 PR 标题（`check commit`）；违规用 rebase 改写标题，
  不要靠 squash 掩盖。

## PR 声明（机器读取，必须保留行名）

- `Fixes #N`（或 `Refs #N` / `No issue`）
- `Spec change: no` 或 `Spec change: yes — docs/spec/<path>`（yes 必须指向本次 diff 里真实修改的 spec 文件）
- `Evidence: <你实际跑的命令与结果、截图或数字>`（不许只写「测试通过」）
- `Changes a default: no` 或 `Changes a default: yes — <改了什么>, old behaviour kept behind <设置>`
- 改了 `src/client.mjs` 或 `.dsh-plugin/client.js` 时另写 `视觉影响: 无` 或 `视觉影响: 有 — <说明+截图>`
- 动门禁/测试/spec/hooks/分支保护时写 `Gate change: yes` 并等属主批准。

## 门禁

权威入口 `node tools/xtask.mjs ci`；编辑循环 `node tools/xtask.mjs ci --fast`（约 10 秒，含策略、技能、文档、
清单、只减清单、bundle、许可证与单元断言）。CI 的聚合 `ci` 是唯一必需检查：ready PR 跑
fast + agents（crafty 漂移检查）+ pr-declarations（声明行/提交/分支拓扑）+ e2e。草稿 PR 不跑 CI。

| 命令 | 用途 |
|---|---|
| `node tools/xtask.mjs ci --fast` | 编辑循环 |
| `node tools/xtask.mjs ci` | 权威门禁（含 27 个 e2e） |
| `node tools/xtask.mjs skills` `docs` `lists` `policy` `ratchet` `bundle --check` `licences` | 各单项门禁 |
| `node tools/xtask.mjs e2e [spec]` | 单个/全部 e2e |
| `node tools/xtask.mjs accept` | 人工验收清单 |
| `node tools/xtask.mjs release` | 版本、tag、发布物完整性 |
| `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check` | crafty 框架漂移检查 |

钩子：`pre-commit`（crafty checkout 隔离 + 漂移检查）、`commit-msg`（`xtask policy`）、`pre-push`（重放 policy + 全量 ci）。
`.githooks/*.d/` 下脚本命名 `NN-name.sh`，编号同目录唯一。

## 合并

- agent 永不合并；合并由项目属主执行：`gh pr merge --squash --match-head-commit`（保留项目 squash 约定）。
- `risk.auto_merge.enabled=false`：2.0 确定性 gate 只会在 PR 上留下 `crafty:merge-request` 评论与原因，
  由属主决定并手动合并。
- 合并前：PR 非 draft、聚合 `ci` 绿、评审线程已解决、与主干同步；`approved-for-ci` 标签按需由维护者添加
  （作者不给自己加）。

## 测试与只减清单

- 行为回归放进既有区域文件：`scripts/check.mjs` 对应小节或 `e2e/specs/<area>.mjs`，不新建 per-bug 文件。
- 一个 spec 一个场景；失败截图落 `e2e/fail-*.png`，出现即失败信号。
- 不许为通过而放宽期望值、忽略用例或改写测试输入；判据错先改判据。
- `tools/ratchet/` 下的清单只能变短：`host-shims.txt`（宿主补丁点）、`uncovered-specs.txt`（未覆盖 spec）、
  `manual-acceptance.txt`（人工验收，带到期日，过期即失败）、`bundle-bytes.json`（字节预算）。
- 需要真实宿主/真机/外部环境的验证，跑一次后把运行回执写进 `docs/reference/receipts/`（冻结后不改）。

## 发布

- 版本唯一源是 `package.json`，tag 为 `v<version>`，两者与发布物由 `node tools/xtask.mjs release` 校验。
- 发布流程：打 tag → `.github/workflows/release.yml` 构建 `dist/*.tgz` 与 SHA256SUMS → 生成 **draft** release →
  属主核验并发布 → `.github/workflows/npm-publish.yml` 用 OIDC Trusted Publishing 发布 npm。
- agent 不打 tag、不建 Release、不 publish。

## 规则从哪来

- 能机械判定的，写成 `node tools/xtask.mjs` 的子命令或 crafty 检查；执行不了的才留在文字里。
- 新增一条硬规则时，同一提交里必须写出执行它的检查，或在 `AGENTS.md` 里标 `judge`。
- 纯过程性决定写进本文件或提交正文；会被反复争论的取舍写 `docs/spec/decisions/ADR-NNNN-*.md`。
