# 窗格呈现契约（ui）

> 适用路径: `src/core.mjs`（派生与几何）、`src/client.mjs`（挂载、布局、渲染、交互、样式）
> Enforced by: `node tools/xtask.mjs unit` + `node tools/xtask.mjs e2e`
> Status: current

## 拥有

- 活动区/历史区的条目派生、排序、卡片签名与渲染。
- 三档呈现（`full`/`medium`/`compact`）、几何常量、滚动锚与迁移动画。
- 等待三类（阻塞等待/完成提醒/错误提醒）的呈现与确认按钮。
- 桌面贴边列/窄条、移动抽屉与头部开关。

## 不变量

- **INV-1** 主会话卡片按工作区侧栏顺序排布；未归入工作区的主会话排在所有工作区之后并保持出现顺序。子代理卡与后台任务卡始终跟随母卡，以缩进与层级连接线表达直属关系。
- **INV-2** 会话存在活动后代时，其全部有效母会话保持运行中呈现且不得进入历史区；委托周期内按同一锚点连续推进、暂不产生完成提醒。
- **INV-3** 一个会话要么在活动区、要么在历史区，绝不同时出现；历史区只含主会话，候选耗尽后不再重复加载，滚到底部本身不触发追加。
- **INV-4** 等待三类以「类型胶囊 + 正文」呈现并脉冲；阻塞等待金色、完成提醒绿色、错误提醒红色；标题状态点不闪烁，描边/光晕强度一致。
- **INV-5** 当前会话恒为最高视觉层：前台态外环宽度、光晕半径与描边不透明度均大于等待提醒卡与后台态；后台态保留可辨蓝色但明显弱于前台态。
- **INV-6** 显示档位是裁剪的唯一输入；紧凑档不为不可见内容传输日志数据或构建 DOM，切回更高档按既有渐进语义恢复。
- **INV-7** 滚动锚以当前会话卡片顶部相对滚动视口的位置为准；切档后的补偿窗为 1500ms，超出边界由浏览器钳制，当前卡不得滚出可视视口。
- **INV-8** 窗格不改写宿主内容、不删除宿主节点；只滚动自身列表并适配桌面布局；页面切换期间显隐与展开形态不变。
- **INV-9** 工作项时间线总行数 ≤4；存在指令锚行时其后为最近最多 3 个工作显示行，当前活动行保留在末行、不得被锚行裁剪。
- **INV-10** 渲染签名未变则整轮跳过 DOM 写入；任一步写入失败不提交签名，下一帧重试；列表 `pending/error` 显示加载态，不冒充空态。
- **INV-11** 模型上下文不得以 preset 名称冒充模型；模型或 reasoning level 缺失时保持空白，选择变更时跟随更新。
- **INV-12** 每个显示档位下，轮内状态订阅、回合统计与完成确认通道、列表订阅都保持正常；被裁剪数据在切回更高档后恢复。
- **INV-13** 迁移与进度动画受 `prefers-reduced-motion` 门控（跳过 transition，状态脉冲保留）；迁移动画约 300ms。

以上统一 —— Enforced by: `node tools/xtask.mjs unit` + `node tools/xtask.mjs e2e`

## 契约

### 档位

- 取值 `full`/`medium`/`compact`，默认 `medium`；非法输入归一 `medium`；循环 紧凑→中间→完整→紧凑。
- 载体：窗格根 `data-density`；持久化键 `dsh-activity-pane:density`；会话状态变化不改已选档位。
- 三档内容差异与逐档资源纪律见 `docs/reference/why/density-tiers.md`，以下是必须保持的边界：
  - 紧凑档主会话不建立/保持日志窗口订阅，不发起日志分页深翻；子代理窗口恒不裁剪。
  - 后台任务子卡只在完整档构建；数量注/闪烁门控不随档位停摆。
- 逐秒时钟由 `runningClockWanted` 单点判定：开放回合会话、委托周期母卡、运行中子代理驱动；后台任务不单独驱动。

### 卡片状态机

- 主会话状态：`running`、`awaiting`（`waitClass` = `blocked`/`done`/`error`）；子代理仅在活动时出现；后台任务产出 `job` 子卡。
- 进入条件：自身运行中、存在阻塞等待、未确认完成（`lastTurnEnd > ackedAt`）、错误回合、存在活动后代。
- 解除条件：显式确认写回、新回合覆盖结束登记、后代耗尽后宽限期超时。

### 几何

- 桌面列宽 200–480px，默认 280px（`clampPaneWidth`）；折叠窄条 34px；缩进槽 16px。
- 缩进槽宽三处耦合：`INDENT_PX`、轨道 CSS 偏移、列表 gap，改任一须同步并有单元断言钉住。
- 移动断点 ≤767px；抽屉宽 `min(84vw, 320px)`；回顶阈值 `scrollTop > 200px`。
- 其余几何常量（手柄命中区、开关命中盒、按钮尺寸、行尾胶囊宽）以 `docs/reference/why/density-tiers.md` 的几何表为准，`scripts/check.mjs` 钉住耦合项。

### 视觉优先级

- 前台态：最强描边、外环与光晕；后台态：同色相降权；等待三类：保留色相语义但整体不压过前台态。
- 当前会话判定两维：`data-current` 表选中、`data-foreground` 表主区域在会话视图（`layout.panelInfo.activePanelId === null`）。
- 身份与颜色：`workspaceKey` 路径优先、名称兜底；每个身份独立哈希到固定前景/背景槽位，互不影响。

## 边界

- 不做数据面第二套判定：所有派生一律调用 `src/core.mjs`，`client.mjs` 不自建判定。
- 不持有宿主数据状态、不写入宿主、不 patch 第三方插件。
- 不依赖折叠插件存在；折叠分组是窗格自有数据层派生。

## 失败行为

- 任一步渲染写入失败：不提交渲染签名，下一帧重试。
- 列表 `pending`/`error`：显示加载态，不冒充空态；字段就绪就地填充。
- 宿主服务缺失：对应区域降级（无徽标/无 jobs/无连接状态），不阻断其余。

## 怎么测

- `scripts/check.mjs`：活动区/排序/点击跳转、档位归一、几何夹取、时间线折叠、等待卡断言。
- `e2e/specs/`：`compact-density`、`density-resource`、`desktop-layout`、`mobile-drawer`、`mobile-shell`、`resize`、`back-to-top`、`visual-hierarchy`、`card-content`、`long-list`。
- 人工验收：`accept-ui-badge-colors`、`accept-ui-connectors`、`accept-completion-stats`（见 `tools/ratchet/manual-acceptance.txt`）。
- 理由与实现细节：`docs/reference/why/density-tiers.md`；术语：`docs/spec/glossary.md`。
