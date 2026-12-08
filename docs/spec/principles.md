# 规范条目（dsh-activity-pane）

> 跨领域的硬规则在 `AGENTS.md`「Hard rules」里（最多 10 条），本文件不重复，只写其余条目。
> 每条 ≤ 2 行，结尾必须带执行器：`Enforced by: <命令>` / `Enforced by: declare: <声明行/标签/模板>` /
> `Enforced by: judgment（<谁在哪看>）`。
> 语言与领域规则只保留被采纳的菜单 ID（TS/WEB/XD），未采纳的规则与原因见交付报告与 `.crafty.json`。

## 数据与持久化

- 宿主侧用户可见状态只经注入的 `storageDomain` 写回；客户端乐观更新失败必须回滚本地游标并恢复提醒，不得静默丢弃。 —— Enforced by: `node tools/xtask.mjs unit`
- 存储域字段只增不删、保持可选可空、版本不 bump；新增表一律用新域名（`dsh_activity_pane` → `dsh_activity_pane_turns` 的既有先例）。 —— Enforced by: `node tools/xtask.mjs unit`
- localStorage 的档位/宽度脏值与旧值必须归一为合法值，不得抛错，刷新后恢复。 —— Enforced by: `node tools/xtask.mjs unit`
- 落盘失败只告警、不丢内存权威态，后续重标脏重写；缺口由全量重放自愈。 —— Enforced by: `node tools/xtask.mjs unit`

## 分层与模块边界

- **WEB-01** 依赖方向单向且无环：`src/host.mjs` 只依赖 `src/core.mjs`；`core/navigation/client` 无 ES import（bundle 拼接）；新增跨模块依赖同提交更新架构表。 —— Enforced by: `node tools/xtask.mjs docs`
- 宿主侧不做呈现判定、不轮询、不写会话日志；派生判定只放 `src/core.mjs`，浏览器侧不自建第二套判定。 —— Enforced by: judgment（评审对照 `docs/spec/areas/ui.md` 与 unit 断言）

## 生成物与字节契约

- **TS-08** `.dsh-plugin/client.js` 只由 `scripts/build-client.mjs` 生成，禁止手改；改 `src/` 同提交重建。 —— Enforced by: `node tools/xtask.mjs bundle --check`
- **WEB-07** bundle 字节预算只减：`tools/ratchet/bundle-bytes.json` 只能变小，`--bless` 只接受更小值。 —— Enforced by: `node tools/xtask.mjs ratchet`

## 测试与只减清单

- 修 bug 必须带一个修复前会失败的测试；回归断言放进既有区域文件，不新建 per-bug 文件。 —— Enforced by: judgment（评审检查测试是否先红后绿）
- 期望值与 golden 只能因判据错误而改；PR 正文说明推导，禁止为通过而放宽、忽略或改写测试输入。 —— Enforced by: `node tools/xtask.mjs ratchet`
- 新增 e2e spec 必须登记到 `tools/ratchet/uncovered-specs.txt` 基线；人工验收项带原因与到期日，过期即失败。 —— Enforced by: `node tools/xtask.mjs ratchet`

## 依赖与许可

- **TS-07** 依赖只从 lockfile 安装（`pnpm install --frozen-lockfile`），发布走 OIDC；不手工装未登记依赖。 —— Enforced by: `node tools/xtask.mjs licences`
- 新增依赖、资产或摘编代码必须登记 `ATTRIBUTION.md` 并通过许可证门（拒绝 GPL/AGPL/SSPL 等 copyleft）。 —— Enforced by: `node tools/xtask.mjs licences`

## 宿主兼容

- **XD-06** 支持代际矩阵与 `src/**` 注释中的版本 token 一致；矩阵增减与 CI 宿主 pin 变化同提交更新。 —— Enforced by: `node tools/xtask.mjs docs`
- 兼容补丁一处一行登记在 `tools/ratchet/host-shims.txt`，只减不增；移除补丁时同提交删行并更新矩阵。 —— Enforced by: `node tools/xtask.mjs ratchet`

## 发布

- **XD-04** 版本号在 `package.json`，tag 为 `v<version>`，`files[]` 覆盖实际发布产物；发布物可从 tag 重建、带 checksum，旧版本可重装。 —— Enforced by: `node tools/xtask.mjs release`
- 发布只由人类从 draft release 触发；agent 不 tag、不 publish、不移动已发布 tag。 —— Enforced by: declare: PR 声明行 `Gate change:` + owner 审批

## 用户可见默认值

- **XD-07** 改变用户开箱即得的行为（默认档位、默认宽度、命令/工具的常规用法）时，PR 必须写 `Changes a default:` 并等 owner 决定；旧行为保留在设置项或 legacy 值后。 —— Enforced by: `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check pr`

## 仓库卫生

- 提交身份必须是真实账号；提交标题为 Conventional Commits（英文 type/scope + 中文摘要），正文三段 `## 原因`/`## 影响`/`## 取舍`。 —— Enforced by: `node tools/xtask.mjs policy`
- 禁止把 `tmp-*`、`.chrome-debug*`、生成物入库；禁止 AgentMap 遗留 `R-NN-NNN`/`AC-NN` 锚点回流。 —— Enforced by: `node tools/xtask.mjs policy`
- 规范清单排序、`.githooks/*.d` 脚本 `NN-name.sh` 编号唯一。 —— Enforced by: `node tools/xtask.mjs lists`
- **WEB-08** 不引入死文件、死导出或未使用依赖；删除先于新增。 —— Enforced by: judgment（ship-change 自检 + 评审；后续可用 knip 升级为 check）
