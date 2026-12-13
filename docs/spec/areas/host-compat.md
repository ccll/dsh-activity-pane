# 宿主兼容契约（host-compat）

> 适用路径: `src/client.mjs`、`src/core.mjs` 的宿主探测点与 `e2e/boot.mjs` 夹具；`src/host.mjs` 不按版本分支
> Enforced by: `node tools/xtask.mjs docs`（矩阵 ↔ `src/**` 版本 token、CI pin 一致）+ `node tools/xtask.mjs ratchet`（补丁只减清单）
> Status: current

同一份 bundle 在两代宿主上工作。兼容分支只保留在 `src/` 源码与端到端夹具中；支持代际、补丁点或
CI 宿主版本变化时同步更新本文件（**XD-06** 支持窗口声明并验证）。

## 宿主矩阵

| 宿主版本 | 状态 | 关键差异 |
|---|---|---|
| 0.1.5 | 已退役 | 仅历史注释提及，无活跃补丁；差异入口为旧代快照与日志口径：事件 seq 空间被重编时水位自愈并全量重放（`src/host.mjs:238`、`src/core.mjs:2604`）；会话快照不再携带会话内容，工作项统一取自日志分页（`src/client.mjs:4338`）；快照不再携带 turnTimings，开放回合起点改由宿主侧 busy 记账兜底（`src/client.mjs:5207`）。 |
| 0.2.0 | 当前支持 | CI clean runner 的 pin 为 `0.2.0-rc.2`，同代差异入口：retain/release 承载会话引用代际，binding() 只借用已保留代际（`src/client.mjs:2679`）；jobsBySession 从列表快照移除，任务 roster 改经 jobs 服务的 state.rows 快照（`src/client.mjs:13`）；current 从列表快照移除，当前会话以行上 retainedBy.mainView 推导（`src/core.mjs:1669`）；待确认、待审查、待回复经 sessionStatus 统一状态面承载（`src/client.mjs:2982`）；会话导航改经 uiWorkspace.openSession（`src/client.mjs:5612`）；scrollbar-width token 收窄到 5px，调宽手柄须与原生滚动条分离（`src/client.mjs:173`）。 |
| 0.2.2 | 当前支持 | `0.2.2-rc.1` 实测的同代差异入口：窄视口新增宿主自己的浮动侧栏开关，开关落位须按可见命中盒避让（`src/client.mjs:1742`）；壳层 3.3.x 在标题行下新增 Chat/Trajectory 标签行，透明命中带伸入标题行底部，叠置带命中归开关（`src/client.mjs:1755`）。 |

## 兼容补丁

| 补丁点 | 位置 | 为什么需要 |
|---|---|---|
| 任务 roster 订阅 | `src/client.mjs:13` | 0.2.0 起列表快照不再携带 jobsBySession，后台任务须改经 jobs 服务的 state.rows 订阅。 |
| 会话引用代际 | `src/client.mjs:2679` | 0.2.0 起 retain/release 承载会话代际，旧的显式打开与释放调用已移出会话面。 |
| 当前会话推导 | `src/core.mjs:1669` | 0.2.0 起列表不再携带 current，须以 retainedBy.mainView 引用计数推导。 |
| 子代理目录读取 | `src/core.mjs:1699` | 0.2.0 起 subagentsByParent 移除，须改读列表投影 projectionsBySession。 |
| 等待状态面 | `src/client.mjs` 的 `apply` 和 `installServiceSubscriptions` | 0.2.0 起等待类别取自 `sessionStatus` 快照。若 `uiSession` 有此字段，直接挂载。宿主将它作为独立子服务提供时，先注入 `uiSession.sessionStatus`，再在该上下文中订阅和读取快照。 |
| 会话导航 | `src/client.mjs:5612` | 0.2.0 删除 sessions.open，导航改经 uiWorkspace.openSession。 |
| 滚动条宽度 token | `src/client.mjs:173` | 0.2.0 起宿主 scrollbar-width token 收窄到 5px，须以 max() 保底避免手柄压住滚动条命中区。 |
| 窄视口壳层开关避让 | `src/client.mjs:1742` | 0.2.2 起窄视口新增宿主浮动侧栏开关，开关落位须按可见命中盒避让。 |
| 壳层标签行叠置 | `src/client.mjs:1755` | 壳层 3.3.x 新增 Chat/Trajectory 标签行，透明命中带伸入标题行底部，须以置顶与命中归开关处理。 |
| 事件 seq 水位自愈 | `src/host.mjs:238` | 0.1.5 的 V3 迁移会重编事件 seq，水位超前时须从空状态全量重放。 |
| 开放回合起点兜底 | `src/client.mjs:5207` | 0.1.5 起快照不再携带 turnTimings，开放回合起点须由宿主 busy 记账提供。 |
| 日志为工作项来源 | `src/client.mjs:4338` | 0.1.5 起快照不再携带会话内容，工作项须经日志分页读取。 |

## 回执

- [0.2.0-rc.2 布局回执](docs/reference/receipts/2026-11-16-t193-020-layout.md)
- [0.2.2-rc.1 布局回执](docs/reference/receipts/2026-11-16-t193-022-layout.md)
- [0.2 与 0.3 会话状态挂载验证](../../reference/receipts/2026-12-13-session-status.md)

## 不变量

- **INV-1** 宿主版本矩阵与 `src/**` 注释中的版本 token、CI 宿主 pin 保持一致；矩阵增减同提交更新。 —— Enforced by: `node tools/xtask.mjs docs`
- **INV-2** 每个兼容补丁一处一行登记在 `tools/ratchet/host-shims.txt`，只减不增；移除补丁同提交删行。 —— Enforced by: `node tools/xtask.mjs ratchet`
- **INV-3** 同一份 bundle 在两代宿主上工作，差异只出现在客户端探测点与 e2e 夹具，宿主侧代码不按版本分支。 —— Enforced by: judgment（评审对照本文件与 `e2e/boot.mjs`）

## 更新规则

- 新增或移除兼容补丁时，同一提交更新本文件。
- 支持代际增减或 CI 宿主版本变化时，同步更新宿主矩阵与回执。
