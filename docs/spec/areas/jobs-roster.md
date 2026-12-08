# 后台任务 roster 契约（jobs-roster）

> 适用路径: `src/client.mjs`（jobs 订阅与派生）、`src/core.mjs`（任务归一与签名）
> Enforced by: `node tools/xtask.mjs unit` + `node tools/xtask.mjs e2e`
> Status: current

## 拥有

- 从壳层 `jobs` 客户端服务消费任务快照与每会话 roster 订阅。
- 在跑任务的数量注、任务子卡、闪烁门控与档位剔除。

## 不变量

- **INV-1** 后台任务只作标注与子卡呈现，不改变会话的活动归属、等待类别或提醒成立。
- **INV-2** 每会话 roster 经 `jobs.watchRows(id)` 引用计数共享流；列表离开即 stop 并除名；列表 prune/代际更替/卸载是释放点。
- **INV-3** 任务视图订阅与母卡数量标注不随显示档位停摆；子卡只在完整档构建，中间/紧凑档从活动条目剔除。
- **INV-4** 任务快照形状非法时签名空串、派生按无任务处理，不抛错；服务缺失整轮跳过。
- **INV-5** 单会话订流失败不缓存失败态，下一帧重试。
- **INV-6** 子卡是纯展示：不绑激活、不设按钮语义、无悬停反馈。

以上统一 —— Enforced by: `node tools/xtask.mjs unit`

## 契约

### 数据面

- 任务快照：`jobs.state.getSnapshot().rows`，形状 `Record<sessionId, JobView[]>`。
- 订阅两层：`jobs.state.subscribe` 驱动渲染帧；`watchRows(id)` 维持每会话 roster 活跃引用。
- 读点单点 `jobsRowsOf()`：订阅回调与基线重置共用同一取法。
- 去抖签名 `jobsPaneSignature(rows)` 只覆盖在跑任务（id、kind、label、status、startedAt）；不变不点亮渲染轮。
- 代际更替时以当帧快照重置 `lastJobsSignature`。

### 条目派生

- `liveJobsOf(rows, id)` 取 `status ∈ {running, stopping}`，按 `startedAt` 升序；归一字段 `{id, kind, label, status, startedAt}`，非法剔除。
- 活动区母卡与历史卡都携带 `liveJobs`，不改变入选判定与排序。
- 每个在跑任务另产出 `kind: "job"` 子条目：复合 id `job:<sessionId>:<jobId>`、`parentId` 为母会话、`depth` 为母深度+1、标题取 `label`，另带 `jobKind/jobStatus/jobStartedAt`。
- 子条目只由活动区母卡产出；历史卡只标注数量。

### 呈现

- 数量注文本 `后台 ×N`，由 `jobsChipState(entry)` 单点判定文本、隐藏与闪烁；闪烁条件：卡片处于等待态、非阻塞等待、自身回合未运行、存在在跑任务；以卡根 `data-jobs-blink` 驱动 CSS 脉冲。
- 任务子卡第一行状态点（running 蓝、stopping 琥珀，仅两态闪烁）+ 工具名 + 右对齐时长；`jobKindLabel` 映射 `bash`→Bash、`pwsh`→PowerShell、`subagent`→子代理，未知 kind 原样。
- 第二行任务内容原文，mono 单行省略，原生 tooltip 显示全文；内容为空整行隐藏。
- 时长随时钟推进写入 `jobsAgeSec` 秒桶进入渲染签名。

## 边界

- 不改变母会话活动归属与等待类别；不驱动逐秒时钟（`runningClockWanted` 不因后台任务为真）。
- 不新增第二套任务状态来源；只读壳层 `jobs` 服务。

## 失败行为

| 场景 | 结果 |
|---|---|
| `jobs` 服务缺失 | 整轮跳过，无标注无子卡 |
| `watchRows` 不存在 | 不建立 roster 订阅，仍消费 `state.rows` |
| 单会话订流抛错 | 下一帧重试 |
| 快照形状非法 | 签名空串、派生按无任务处理 |
| 流已断（卸载/代际更替） | stop 抛错被吞，除名继续 |

## 怎么测

- `e2e/specs/background-jobs.mjs`：数量注、任务子卡、闪烁门控、档位剔除与母卡状态。
- `scripts/check.mjs`：`liveJobsOf`、`jobsPaneSignature`、`jobKindLabel`、`jobsChipState` 断言。
- 理由与实现细节：`docs/reference/why/jobs-roster.md`。
