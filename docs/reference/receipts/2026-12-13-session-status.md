---
date: 2026-12-13
status: frozen
kind: smoke
---
# 活动会话与最近历史的挂载验证

在 macOS arm64 上使用 Node 24.22.3、仓库锁定的 Playwright 和无头 Chromium。每个用例由 `e2e/boot.mjs` 启动独立的 DSH Web 和回环模拟模型。

在 DSH `0.3.0-rc.1` 上运行 `node e2e/run.mjs session-lifecycle`，修复前的 `61046d0` 只显示两个分区标题，等待“暂无活动会话”超过 30 秒后失败。修复后，分别将下列宿主的 `dsh` 放在 `PATH` 首位，用同一份客户端运行 `node tools/xtask.mjs e2e auto-update session-lifecycle`。

| DSH Web | `auto-update` | `session-lifecycle` |
|---|---|---|
| `0.2.0-rc.2` | 通过 | 通过 |
| `0.2.2-rc.5` | 通过 | 通过 |
| `0.3.0-rc.1` | 通过 | 通过 |

`auto-update` 覆盖等待回答、刷新恢复、答复后继续运行和完成提醒。`session-lifecycle` 覆盖空状态、运行卡、完成确认和移入最近历史。此次对 0.3 的验证范围限于这两个用例。
