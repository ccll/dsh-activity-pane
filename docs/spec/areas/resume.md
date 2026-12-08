# 断流恢复与回填契约（resume）

> 适用路径: `src/client.mjs`（三条恢复通道）、`src/host.mjs`（回合记账回填）
> Enforced by: `node tools/xtask.mjs unit` + `node tools/xtask.mjs e2e`
> Status: current

## 拥有

- 回前台时渲染管线、自建 SSE、壳层连接三条独立恢复路径。
- 宿主侧 `GET /busy?ids=` 触发的懒回填与增量水位收敛。
- 客户端懒回填与失败退避；留痕与测试接缝。

## 不变量

- **INV-1** 事件是唯一事实来源；自建 SSE 连接即收全量快照，此后只收增量；壳层连接重建后重发全量。
- **INV-2** 三条恢复通道彼此独立：任一通道缺失或抛错不得阻断其余通道。
- **INV-3** 回前台恢复由事件驱动（`visibilitychange` / `pageshow(persisted)`），不以定时器自检、不逐帧逼近轮询。
- **INV-4** 回填只增量应用未覆盖事件（`seq > watermarkSeq`），水位衔接保证不重复不遗漏；seq 空间被重编时强制全量重放。
- **INV-5** 每会话至多一个在途回填（单飞）；实时事件在回填在途时排队等待，避免快照覆盖实时效果。
- **INV-6** 客户端懒回填只补本地缺失 id，不覆盖既有记录；失败后该 id 30s 内不重试，权威来源始终是 SSE。
- **INV-7** 落盘按脏键 500ms 尾沿合帧；崩溃窗口内缺口由下一次全量重放自愈，水位不回退。

以上统一 —— Enforced by: `node tools/xtask.mjs unit` + `node tools/xtask.mjs e2e`

## 契约

### 通道一：渲染管线

- 触发：`visibilitychange` 到 `visible`，或 `pageshow` 且 `persisted === true`。
- 动作：清在途 `syncThrottleTimer`，按最新日志窗口补算流式派生一次，再调度一轮 `deliverSync`。
- 目的：解除 `syncScheduled` 永久置位导致的后续更新早退。

### 通道二：自建 SSE

- acks/busy 通道在回前台时**无条件**重建连接：先 `close` 再 `new EventSource`。
- 收敛 `CLOSED` 与半开死连接；未知事件类型忽略（向前兼容）。
- 无 `EventSource` 时静默降级。

### 通道三：壳层连接重建

- 入口 `ctx.get("connection")`（软依赖，不在 `inject` 清单）。
- 触发：hidden→visible 边沿且隐藏 ≥30000ms，或 bfcache `pageshow(persisted)` 无条件触发。
- 仅触屏形态（`(hover: none) and (pointer: coarse)`）重建；桌面鼠标形态不重建。
- 去重：两次重建间隔 ≥2000ms；`reconnect()` 中止当前 generation 并立即重连。
- 缺失/抛错时静默，不阻断通道一与通道二。
- 测试接缝：URL fragment `dap-e2e-resume-reconnect-ms` 覆盖隐藏时长阈值（上限 3600000ms），不改变生产门控。

### 宿主侧回填

- `GET /dsh-activity-pane/api/busy?ids=` 对每个非空 id 触发 `ensureTurnStatsFresh`；单飞。
- 收敛函数 `reconcileTurnStats(current, records, options)`：无记录/水位非法/水位超前/强制重放走全量，否则 `seq > watermarkSeq` 增量。
- 启动扫描：残留开放回合按日志最后事件时刻强制结算；无 `watermarkTime` 的旧记录强制全量重放一次。
- 实时登记遇到低 seq 但事件时刻更新的情形：判定 seq 重编，强制全量重放。
- 回填结果写内存权威、标脏落盘、向 busy SSE 广播 patch。

## 边界

- 宿主侧不按宿主版本分支；版本差异在客户端探测点。
- 不做逐帧轮询；不以 GET 响应覆盖 SSE 权威态。

## 失败行为

| 场景 | 结果 |
|---|---|
| 无 `EventSource` | 对应通道缺席，其余功能正常 |
| `connection` 缺失或重连抛错 | 壳层通道降级，其余恢复通道照常 |
| acks 写回失败 | 本地游标回滚，提醒恢复 |
| 回填读取失败 | 保留既有记账，下次请求重试 |
| 壳层代际更替 | 先释放旧订阅与引用再绑定新代际 |

## 怎么测

- `e2e/specs/`：`connection-resume`、`connection-resume-desktop`、`mobile-resume`、`hidden-derive-resume`、`busy-backfill-race`。
- `scripts/check.mjs`：`reconcileTurnStats`、`totalBusyDisplayMs`、`createDirtyFlusher`、`parseBusyIdsParam` 断言。
- 人工验收：`accept-shell-remount`（外壳视图级重挂载后自愈与长跑空闲）。
- 理由与实现细节：`docs/reference/why/resume.md`。
