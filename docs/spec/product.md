# 产品范围与需求（dsh-activity-pane）

> Enforced by: judgment（范围判断在 issue/PR 讨论）+ PR 声明行 `Spec change:`
> Status: current

## 一句话

DeepSeek Harness Web 的活动会话总览窗格：把正在运行、等待用户行动的会话与最近历史收拢到一个
可贴边、可滚动的窗格，用户一屏掌握全部需要关注的会话并一键直达；插件只依赖宿主原生服务，安装与
卸载可逆。

## 现在要做（Scope）

| ID | 能力 | 验收口径 |
|---|---|---|
| R-0001 | 一屏掌握：活动区一次列出全部运行中与等待行动的主会话，状态变化自动更新 | 活动区条目集合等于宿主快照中满足活动判定的主会话；e2e `long-list`、`activity` 相关断言 |
| R-0002 | 一键直达：卡片点击/键盘激活切换当前会话并高亮当前会话 | 激活后宿主当前会话切换、卡片 `data-current` 生效；unit 点击跳转断言 + e2e `navigation` |
| R-0003 | 等待提醒：阻塞等待、完成提醒、错误提醒以「类型胶囊 + 正文」呈现并脉冲提醒，确认按钮写回宿主 | 三类卡面与徽标语义断言；ack 写回后跨客户端同步（unit busy/acks 通道断言、e2e `completion-sync`） |
| R-0004 | 子代理层级：子代理以缩进与层级连接线跟随母会话，母会话在委托周期保持运行呈现 | 子卡跟随/耗尽退出断言（unit 委托周期与层级断言、e2e 层级相关 spec） |
| R-0005 | 卡片信息纵深：模型上下文、折叠工作项时间线、回合统计（速率/缓存/计费 token/耗时） | 时间线最多 4 行、锚行与尾行规则、统计缺失不伪造（unit 折叠与统计断言） |
| R-0006 | 后台任务：在跑任务以数量注与子卡呈现，不改变活动归属与等待类别 | `jobs` 快照并入派生但不改归属/类别（unit `jobs` 断言、e2e `background-jobs`） |
| R-0007 | 桌面形态：贴边列真实让位，标题区可折叠为窄条，右缘手柄调宽 200–480px 并持久化 | 让位几何、窄条展开、调宽夹取与恢复（unit 几何断言、e2e `desktop-layout`/`resize`） |
| R-0008 | 移动形态：≤767px 为默认隐藏的抽屉，头部开关展开，点击遮罩收起 | 抽屉开关、遮罩收起、不遮挡主会话（unit 移动判定、e2e `mobile-drawer`/`mobile-shell`） |
| R-0009 | 三档呈现：完整/中间（默认）/紧凑循环切换，档位持久化且是唯一裁剪输入 | 档位归一、持久化与不可见内容不加载（unit 与 e2e `compact-density`/`density-resource`） |
| R-0010 | 历史分区：活动区与最近历史区分区呈现，历史每批 10 条由底部按钮显式追加 | 分区互斥、排序口径与分页增量（unit 历史分页断言、e2e `recent-infinite-scroll`） |
| R-0011 | 宿主兼容：同一 bundle 在两代宿主（0.2.0 / 0.2.2）上工作，差异集中在客户端探测点 | 宿主矩阵 ↔ 源码版本 token 一致（`node tools/xtask.mjs docs`）；两代宿主 e2e 与人工回执 |
| R-0012 | 独立与可逆：只消费宿主原生服务，无第三方插件依赖；外壳重挂载后恢复且不重复实例，卸载干净 | 卸载/重挂载断言（e2e `session-lifecycle`、`auto-update`；人工验收 `accept-shell-remount`） |
| R-0013 | 渲染成本可预算：渲染签名去重、合帧上限 250ms、空闲无唤醒，bundle 字节只减 | `node tools/xtask.mjs ratchet`（bundle-bytes 466060 B ≤ 预算）+ e2e `idle-quiescence`/`incremental-fold-equivalence` |

## 不做（Non-goals）

- **完整正文与历史**：不渲染会话完整正文与完整历史，只展示有限工作项与消息首行预览并提供跳转。
- **会话语义操作**：除完成确认外不提供重命名、取消、队列编辑、直接响应阻塞等待项。
- **装饰性呈现**：不做桌面宠物、主题动画等装饰性呈现。
- **第三方状态路由**：不复用或代理第三方插件的状态路由与轮询协议。
- **多浏览器矩阵**：只承诺 Playwright headless Chromium；Firefox/WebKit 与 axe 可访问性扫描不在承诺内
  （见 `quality.md` 的未验证清单）。

## 约束

- 平台/环境：DSH Web 0.2.0 与 0.2.2 两代宿主；Node 24、pnpm 11。
- 交付方式：npm 包 `dsh-activity-pane`（预构建 `.dsh-plugin/client.js`，OIDC trusted publishing）。
- 合规与许可：MIT；来源致敬与摘编登记在 `ATTRIBUTION.md`（dsh-answer-pet 设计启发、dsh-auto-collapse
  MIT 数据层移植、Lucide ISC bot 图标几何）。
- 性能/离线/隐私：不收集遥测、不落用户正文；窗格只读消费宿主数据，唯一写回是完成确认。

## 待决问题

- 宿主 0.2.2 常驻布局几何回执仍待补（见 `docs/reference/receipts/`，0.2.0 回执已冻结）。
- 空闲期长连接按需断开的语义（issue #7）尚未决定，涉及完成提醒即时性权衡。
- 移动端抽屉背景模糊的降级阈值（issue #8）需要真机样本后决定。

## 相关

- 架构：`docs/spec/architecture.md`
- 质量与证据：`docs/spec/quality.md`
- 人类向说明：`docs/reference/README.md`
- 方向与进度：`ROADMAP.md`
