# 来源与许可登记（ATTRIBUTION）

本文件是**许可与出处的唯一账本**。`cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check` 会检查 `.crafty.json` `assets.dirs` 下的每个
文件是否在此有一行；删除资产时同一提交删掉对应行。本仓库许可证为 MIT（见 `LICENSE`）。

规则：

- 只收**原创**或**开放许可**的资产；不得来自商业产品（图标、截图、字体、文案都不行）。
- 一行一个文件或一个组件；路径写仓库相对路径，放在反引号里。
- 许可写 SPDX 标识符（`CC0-1.0`、`MIT`、`Apache-2.0`、`OFL-1.1`…）；自有原创写 `original`。
- `source` 写可核验的出处（作者/仓库/URL/购买凭据编号）；无法核验就不要用这个资产。

## 资产文件（`assets/`）

| path | origin / author | licence | added | notes |
|---|---|---|---|---|
| `assets/screenshot-desktop-dark.png` | 原创：本项目 README 截图（隔离演示环境） | original | 2026-08-20 | README 展示用，非运行时资产 |
| `assets/screenshot-desktop-light.png` | 原创：本项目 README 截图（隔离演示环境） | original | 2026-08-20 | 同上 |
| `assets/screenshot-mobile-dark.png` | 原创：本项目 README 截图（移动抽屉） | original | 2026-08-20 | 同上 |
| `assets/screenshot-mobile-light.png` | 原创：本项目 README 截图（移动抽屉） | original | 2026-08-20 | 同上 |

## 改编与致敬（无 vendored 文件，记录披露义务）

| 组件 | origin / author | licence | added | notes |
|---|---|---|---|---|
| 卡片设计思路（非代码） | `dsh-answer-pet`（Nanki-nn）：https://github.com/Nanki-nn/dsh-answer-pet | 仅构思借鉴，未复制代码 | 2026-08-20 | README「Acknowledgments」已披露 |
| 折叠时间线分组规则（数据层移植） | `dsh-auto-collapse`（a179-sanae）：https://github.com/a179-sanae/dsh-auto-collapse | MIT | 2026-08-20 | 无运行时依赖；规则改写为窗格自有数据层（见 `docs/reference/why/density-tiers.md` 与 `docs/spec/glossary.md`） |
| agent 角色 bot 图标几何 | Lucide `bot` 图标：https://lucide.dev | ISC | 2026-08-24 | 仅取几何并改用小电视形状，见 `docs/reference/why/density-tiers.md` |

## 依赖

运行时依赖 `@deepseek-ai/dsh-storage-domain`、`zod` 与世界范围内 npm 依赖的许可证由
`node tools/xtask.mjs licences`（pnpm 的 licenses list --json）在每次快检时校验，拒绝 GPL/AGPL/SSPL 等
copyleft；依赖清单以 `pnpm-lock.yaml` 为准。新增依赖必须同提交更新本文件（若引入非源码许可义务）并通过许可证门。
