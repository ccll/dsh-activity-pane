# 质量与证据（dsh-activity-pane）

> Enforced by: `node tools/xtask.mjs ci --fast` + `.crafty.json` `checks.evidence` + PR 声明行 `Evidence:` + `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check`
> 目标：让「完成」可判定，而不是靠感觉。

## 完成的标准（Definition of Done）

一个改动算完成，当且仅当：

1. `node tools/xtask.mjs ci --fast` 通过；
2. 行为变化有对应的测试或可复现的证据（见下节）；
3. 受影响的 `docs/spec/` 行已更新，或 PR 里写明为什么不需要（`Spec change:`）；
4. PR 的 `Evidence:` 行写的是**你实际跑的**命令与结果。

## 测试放哪

| 类型 | 位置 | 用来证明什么 |
|---|---|---|
| 单元/契约断言 | `scripts/check.mjs` 的区域小节（按 `// ---- 主题 ----` 分节，禁止 per-bug 新文件） | 纯函数、派生、归一、边界与 DOM 契约 |
| 端到端 | `e2e/specs/<area>.mjs` + `e2e/mock-llm.mjs` 确定性剧本 | 真实浏览器中的用户路径、布局、恢复、移动形态 |
| 黄金/计数 | e2e spec 里对 mock 剧本的计数、终态断言；`tools/ratchet/bundle-bytes.json` | 输出稳定性与预算不回归 |
| 门禁/契约 | `node tools/xtask.mjs {skills,docs,lists,policy,ratchet,bundle,licences}` | 框架与仓库自身的契约 |
| 人工验收 | `scripts/acceptance.mjs`（走查入口 `node tools/xtask.mjs accept`）+ `tools/ratchet/manual-acceptance.txt` | 观感、真机、外部环境类判据；带到期日 |

一个 spec 一个场景；失败截图落在 `e2e/fail-*.png`，出现即失败信号。

## 证据形式

| 改动类型 | 必须给什么 |
|---|---|
| 用户可见的界面变化 | 截图（桌面 1280×800、移动 ≤767px 视口按改动面选择），或 `视觉影响: 无` 声明；PR 正文附图 |
| 宿主兼容/壳层适配 | 对应代际的 e2e 结果 + 人工回执（`docs/reference/receipts/`），写明宿主版本与夹具 |
| 存储/协议/公开契约 | 契约断言的运行输出；存储域字段变化附旧记录可读证明（json 夹具或 unit 断言） |
| 性能相关 | `node tools/xtask.mjs perf` 的 A/B 数字与机器口径；bundle 字节变化用 `node tools/xtask.mjs ratchet` 输出 |
| 纯重构/文档 | 无需媒体，写清验证方式（fast 门禁、链接检查、渲染检查） |

## 回归纪律

- 修 bug 必须带一个**修复前会失败**的测试；不可测时在 PR 里说明原因。
- 修改既有测试的期望值，PR 里必须写推导；「和新输出一致」不算理由。
- 不许为通过而放宽期望值、忽略用例、改测试输入或使用 `--no-verify`。
- 默认分支不允许红色；没有已知失败清单（`ledgers.known_failing`/`quarantined` 为空）。
- e2e spec 新增/删除必须同步 `tools/ratchet/uncovered-specs.txt` 基线；人工验收到期即失败。

## 新增检查 / Adding a check

规则没有执行器就是偏好。新增一条规则、或把 `judge` 升级为 `check` 时按顺序做：

1. **判据**：谓词能从仓库状态判定吗？爆炸半径大或不可逆吗？agent 有作弊动机吗？满足任一才机械化；
   否则诚实标 `declare`/`judge` 并写明评审步骤。九类必须机械化、没有 `accept:` 出口：许可证/copyleft、
   生成物手改、依赖分层、崩溃类、期望值与跳过测试、资产溯源、列表排序、跨目标构建、公共 API 破坏。
2. **选最便宜的原语**：工具链配置 → 排序/唯一 → 尺寸上限 → 引用存在 → 生成-重生成 diff → 依赖图 →
   默认拒绝扫描 → 只减清单 → 基线差分。
3. **实现为项目命令**（xtask 子命令、node 脚本或 unit 断言），把命令记进 `.crafty.json` 的 `checks.fast`；
   不写进 crafty 框架文件。
4. **有历史债就先基线或先 warn**：先写基线，或规则行写 `warning until <date>, then error`。
5. **失败消息带出路**：改什么、跑什么命令。
6. **证明检查会红**：故意违反一次，把输出贴进 PR；恢复后变绿。
7. **登记**：规则行 `— check:`/`Enforced by:`、`docs/spec/coverage.md` 的 tier/detector、必要的只减清单条目；
   门变更写 `Gate change: yes` 并等 owner 批准。

## Oracle 独立性 / Oracle independence

期望值只能来自判据，不能来自实现自己的输出：

| 等级 | 判据 | 用在哪 |
|---|---|---|
| 1 | 闭式解/解析值/不变量 | 时间分级文案、宽度夹取 200–480、档位归一、djb2 色相槽位 |
| 2 | 独立实现或独立程序 | `e2e/mock-llm.mjs` 剧本 vs 真实宿主；JSON 夹具 vs 真实 storageDomain |
| 3 | 性质/不变量检查 | 渲染签名不变则无 DOM 写入、分区互斥、时间线总行数 ≤4、订阅计数归零 |
| 4 | golden/计数（只证明未变，不证明正确） | e2e 计数与终态、bundle 字节 |
| 5 | 实现自己的输出（不接受） | — |

## 需求 → 测试映射

| 需求 | 证明位置 |
|---|---|
| R-0001/R-0002 | `scripts/check.mjs` 活动区/排序/点击跳转小节 + `e2e/specs/navigation.mjs`、`long-list.mjs` |
| R-0003 | `scripts/check.mjs` 等待卡/ack 通道小节 + `e2e/specs/completion-sync.mjs`、`error-reminder.mjs` |
| R-0004 | `scripts/check.mjs` 委托周期/层级小节 + e2e 子代理相关断言 |
| R-0005 | `scripts/check.mjs` 折叠时间线/回合统计小节 |
| R-0006 | `scripts/check.mjs` jobs 断言 + `e2e/specs/background-jobs.mjs` |
| R-0007/R-0008 | `scripts/check.mjs` 几何/移动判定小节 + `e2e/specs/desktop-layout.mjs`、`mobile-drawer.mjs`、`resize.mjs` |
| R-0009/R-0010 | `scripts/check.mjs` 档位/历史分页小节 + `e2e/specs/compact-density.mjs`、`density-resource.mjs`、`recent-infinite-scroll.mjs` |
| R-0011 | `node tools/xtask.mjs docs` + 两代宿主 e2e + 人工回执 |
| R-0012 | `e2e/specs/session-lifecycle.mjs`、`auto-update.mjs` + 人工验收 `accept-shell-remount` |
| R-0013 | `node tools/xtask.mjs ratchet` + `e2e/specs/idle-quiescence.mjs`、`incremental-fold-equivalence.mjs` |

## 已知失败 / 隔离清单

两份清单当前为空：不允许默认分支存在红色；隔离条目必须带 issue 与到期日，修复时同一 PR 删行。

## 未验证清单（诚实记录）

- DSH 0.2.2 常驻布局的几何回执：待补；0.2.0-rc.2 回执已冻结在 `docs/reference/receipts/`。
- Firefox/WebKit 与 axe 无障碍扫描：不做承诺（只测 headless Chromium）。
- Windows/macOS：不承诺；CI 宿主为 ubuntu-latest，本地为 Linux。
- 真机移动端功耗/热：只有人工验收条目（`accept-mobile-thermal`），到期 2027-03-31。
- `node tools/xtask.mjs perf`：仓库未配置 perf 预算文件（仓库暂未配置），perf 门禁走 skip；性能判据以人工 A/B 与 bundle 字节为准。
