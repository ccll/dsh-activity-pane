# 覆盖清单（哪些风险被规则保护）

本表回答「绿了说明什么被保护了」，不重复规则正文。每一行必须落在 `check` / `deny` / `declare` /
`judge` 之一，或（九类 always-mechanise 之外的风险面）写成 `accept: <理由>`；没有层的行是缺口，
`check` 行必须给命令。机制与度量见 crafty `references/27-coverage.md`；本表由框架体检复核，不设通过门槛。

## 资产（可能丢失或损坏的东西）

| 风险面 | 不变量 | 层 | 探测器 / 评审步骤 | 备注 |
|---|---|---|---|---|
| 完成确认游标 `acks` | 确认状态经宿主侧持久化、跨客户端一致；写回失败回滚本地游标 | check | `node tools/xtask.mjs unit`（host-contract 断言） | 存储域 `dsh_activity_pane` v1 |
| 回合记账 `turn_stats` | 累计运行时长/等待时长只由宿主事件配对，冻结语义不丢 | check | `node tools/xtask.mjs unit` + `e2e/specs/busy-backfill-race.mjs` | 存储域 `dsh_activity_pane_turns` v1 |
| 客户端偏好（localStorage） | 档位/宽度归一合法、刷新恢复、脏值不抛错 | check | `node tools/xtask.mjs unit` | 键 `dsh-activity-pane:*` |
| 生成客户端 bundle | 字节与 `src/` 拼接结果一致；手改可发现 | check | `node tools/xtask.mjs bundle --check` + `node tools/xtask.mjs ratchet` | 466060 B 预算只减 |
| 发布产物（npm tgz） | tag/版本/files[] 一致，发布可从 tag 重建 | check | `node tools/xtask.mjs release` + `npm pack --dry-run` | OIDC 发布，draft release 由人发布 |
| 归档历史（决策/回执/worklog） | 只增不改；冻结回执不被改写 | check | `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check`（回执 front matter）+ 评审不改写 | `docs/reference/archive/` 只读 |

## 边界（跨进跨出的东西）

| 风险面 | 不变量 | 层 | 探测器 / 评审步骤 | 备注 |
|---|---|---|---|---|
| 宿主 store 推送 / 会话快照 | 只读消费；非法输入归一退而不抛错 | check | `node tools/xtask.mjs unit` | 壳层 `sessions`/`workspaces` 服务 |
| 会话日志分页 / history | 工作项与预览取自主窗口，缺失字段不伪造 | check | `node tools/xtask.mjs unit` + e2e | 日志读取有上限、紧凑档不读取 |
| 自建 SSE（acks/busy）与壳层连接 | 三条通道各自恢复；半开连接可重建；失败不阻断其余 | check | `node tools/xtask.mjs unit` + `e2e/specs/connection-resume.mjs` | 回填失败 30s 退避 |
| 宿主 DOM/几何（两代壳层） | 只滚动自身列表；不删除/改写宿主节点；补丁点可枚举 | check | `node tools/xtask.mjs docs` + `node tools/xtask.mjs ratchet` | `tools/ratchet/host-shims.txt` 只减 |
| 用户可见默认值 | 默认档位 medium、默认宽度与默认布局变化需 owner 批准 | declare | PR `Changes a default:`（`cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check pr`） | `.crafty.json pr_rules.required` |
| 依赖与许可 | 只从 lockfile 安装；copyleft 拒绝；摘编来源登记 | check | `node tools/xtask.mjs licences` + `ATTRIBUTION.md` | MIT/ISC 摘编已登记 |

## 契约面（会悄悄改变的东西）

| 风险面 | 不变量 | 层 | 探测器 / 评审步骤 | 备注 |
|---|---|---|---|---|
| `sessions.retain/release` 代际 | 只借用已保留代际；释放点覆盖可见性/拆窗/卸载 | check | `node tools/xtask.mjs unit` | 0.2.0 起 |
| `jobs.watchRows` roster | 引用计数共享流；离开列表即停流；订阅归零 | check | `node tools/xtask.mjs unit` + `e2e/specs/background-jobs.mjs` | 服务缺失整轮跳过 |
| 存储域 schema | 字段只增不删、可选可空、版本不 bump；新表新域 | check | `node tools/xtask.mjs unit` | 见 `areas/host-persistence.md` |
| 公开模块依赖 | 单向无环；`src/**` import 图与架构表一致 | check | `node tools/xtask.mjs docs` | WEB-01 |
| 渲染预算 | bundle 字节只减；渲染签名不变不写 DOM；250ms 合帧 | check | `node tools/xtask.mjs ratchet` + `e2e/specs/incremental-fold-equivalence.mjs` | R-0013 |
| npm 包 exports/files | 发布入口与 `files[]` 覆盖真实产物 | check | `node tools/xtask.mjs release` | `.dsh-plugin/` |
| 宿主版本矩阵 | 矩阵与 `src/**` 版本 token、CI pin 一致 | check | `node tools/xtask.mjs docs` | XD-06 |

## 已接受的缺口（accept）

| 风险面 | 为什么现在不覆盖 | 谁接受、何时重审 |
|---|---|---|
| Firefox/WebKit 渲染差异 | 宿主只发 Chromium 壳层；项目不承诺多浏览器 | owner，宿主宣布支持时重审 |
| axe 可访问性扫描 | 无 axe 依赖；键盘/aria 行为由 unit+e2e 覆盖 | owner，增加 axe 工具链时重审 |
| 真机移动端功耗/热 | 只能人工验收（`accept-mobile-thermal`，2027-03-31 到期） | owner，到期或设备更换时重审 |
| 宿主 0.2.2 常驻布局几何 | 回执待补；本轮迁移不动产品行为 | owner，补回执时关闭 |
| 性能 A/B 预算（perf-budget.json） | 仓库暂不设预算；以人工 A/B 与 bundle 字节兜底 | owner，建立预算时升级为 check |

## 生长记录（逃逸缺陷 → 规则）

| 日期 | 逃逸了什么 | 加了哪条规则/测试 | 更新了哪一行 |
|---|---|---|---|
| 2026-11-27 | 插件热重载后旧 HTTP 路由滞留，新实例 `duplicate route` 启动失败、通道退化 400 | 宿主生命周期不变量（路由随 fiber 释放）+ `scripts/check.mjs` 路由/dispose 断言 | `areas/host-persistence.md` 边界行 |
| 2026-12-08 | 两代宿主模型显示名漂移曾使 e2e 假失败 | e2e 只断言共享前缀 `DeepSeek-V4` 与 reasoning level | `areas/host-compat.md` 契约行 |
