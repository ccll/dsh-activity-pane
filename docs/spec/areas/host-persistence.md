# 宿主侧持久化与通道契约

> 适用路径: `src/host.mjs`
> Enforced by: `node tools/xtask.mjs unit`（`scripts/check.mjs` 的 host-contract 分节）
> Status: current

## 拥有

- `src/host.mjs` 的回合登记、确认游标、回合时长记账、HTTP/SSE 通道与持久化落盘。
- `.dsh-plugin/index.mjs` 只做静态转发，实现只在 `src/host.mjs`。

## 不变量

- **INV-1** `session/event` 是记账的唯一事实来源；持久化只是加速与恢复载体，任何缺口都能由全量重放自愈。 —— Enforced by: `node tools/xtask.mjs unit`
- **INV-2** 存储域表 `dsh_activity_pane` v1（`acks`）与 `dsh_activity_pane_turns` v1（`turn_stats`）的字段只增不删、全部可选可空；version 不同即拒绝打开，新表一律落在新 domain。 —— Enforced by: `node tools/xtask.mjs unit`
- **INV-3** 内存 Map 是读-改-写的权威状态；变更顺序恒为「改内存 → 标脏 → 广播 patch」，落盘失败只告警、不丢内存权威态。 —— Enforced by: `node tools/xtask.mjs unit`
- **INV-4** acks 的读-改-写在 `await domainReady` 之后的单个同步段内闭合；busy 按会话串行，不同会话互不阻塞。 —— Enforced by: `node tools/xtask.mjs unit`
- **INV-5** 脏键经 500ms 尾沿合帧落盘；批次间串行、同键写有序；卸载时冲刷与关域在同一 disposer 内串行 await。 —— Enforced by: `node tools/xtask.mjs unit`
- **INV-6** 每个 HTTP 请求先过 `connection.requestRejection(req)`；宿主服务缺失时对应通道逐条降级，不阻断其余功能。 —— Enforced by: `node tools/xtask.mjs unit`
- **INV-7** HTTP 路由注册经 `ctx.effect` 随 fiber 释放；重新 apply 必须能在同一 `webServer` 上再次挂载，旧路由滞留不得让新实例以 `duplicate route` 启动失败。 —— Enforced by: `node tools/xtask.mjs unit`

## 契约

### 存储域

| domain | 表 | 字段 |
|---|---|---|
| `dsh_activity_pane` v1 | `acks` | `lastTurnEnd`、`lastTurnEndKind`、`lastTurnEndError`、`ackedAt` |
| `dsh_activity_pane_turns` v1 | `turn_stats` | `busyMs`、`openTurnStart`、`openWaitStart`、`openWaitKind`、`openWaitId`、`waitedMs`、`watermarkSeq`、`watermarkTime` |

### HTTP / SSE

| 方法 | 路径 | 语义 |
|---|---|---|
| GET | `/dsh-activity-pane/api/acks` | 全量 ack 快照 |
| GET | `/dsh-activity-pane/api/acks/stream` | SSE：连接发全量 `state`，变更发 `patch` |
| POST | `/dsh-activity-pane/api/ack` | 写回 `ackedAt` 并广播；`sessionId` 缺失或非字符串返回 400 |
| GET | `/dsh-activity-pane/api/busy` | 全量或按 `?ids=` 裁剪；仅携带 `ids` 时对每个非空 id 触发懒回填 |
| GET | `/dsh-activity-pane/api/busy/stream` | SSE：连接发全量 `state`，变更发 `patch` |

- `patch` 载荷 `{ upserts: { [sessionId]: record } }`，只含本次变更会话；空 patch 不广播。
- `?ids=` 逗号分隔、逐项 trim、去空、去重；解析不出合法 id 或超过 200 个即整体回退全量。
- busy 下发视图只含 `busyMs`、`openTurnStart`、`waitedMs`、`openWaitStart`；水位与等待种类不下发。
- SSE 连接集合由宿主维护，写失败即移除；卸载时全部 `end`。

### 记账规则

- `turn/end` 的 `lastTurnEnd` 取事件顶层 `time`（非有限数字忽略）；`kind` 取 `data.reason.kind`（非字符串归一 `unknown`）；`lastTurnEndError` 只在 `kind == "error"` 且 message 为字符串时写入，按 Unicode 码点截断 120 字符。非 error 回合清空 error 字段。
- 回合更替保留既有 `ackedAt`：只让旧提醒失效，不清确认游标；主/子会话统一登记，过滤在客户端。
- 等待配对：审批按 id、提问按 `callId`；kind/id 不一致的结算事件忽略；等待不嵌套；`turn/end` 先强制结算未配对等待再累计。
- `totalBusyDisplayMs` = 已完成累计 + 开放回合实时已耗时 − 已配对等待 − 进行中等待；两项都不可得返回 `null`，不以 0 冒充。

## 边界

- 不做呈现判定、不轮询、不写会话日志、不按宿主版本分支（版本差异在客户端探测点）。
- 不删除/改写宿主节点；不修改会话与工作区数据。
- 不新增第二套用户状态写回路径：唯一写回是 `POST /ack`。

## 失败行为

| 场景 | 结果 |
|---|---|
| 落盘失败 | logger 告警；内存态继续；下次变更重标脏；缺口由重放自愈 |
| 崩溃窗口 | 至多丢该 500ms 窗口落盘；水位不回退 |
| 旧记录缺字段 | domain 打开不受影响，字段归一为空 |
| 服务缺失（`webServer`/`storageDomain`/`sessionQuery`/`connection`） | 对应通道逐条降级，其余功能正常 |
| 热重载重新 apply | 旧路由随 fiber 释放，新实例重新挂载成功；不得 `duplicate route` |

## 怎么测

- `scripts/check.mjs`：`applyTurnEventToStats`、`reconcileTurnStats`、`totalBusyDisplayMs`、`buildChannelPatch`、`parseBusyIdsParam`、`createDirtyFlusher`、路由/dispose 断言。
- `e2e/specs/completion-sync.mjs`：跨客户端确认同步与恢复。
- `e2e/specs/error-reminder.mjs`：provider→宿主→SSE→浏览器路径。
- `e2e/specs/busy-backfill-race.mjs`：回填与实时登记交错。
- 实现细节与理由：`docs/reference/why/host-persistence.md`。
