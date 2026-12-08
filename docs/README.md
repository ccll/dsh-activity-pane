# dsh-activity-pane 文档

三类读者，三条入口：

| 你是 | 从哪开始 | 别从哪开始 |
|---|---|---|
| **Agent（改代码）** | 仓库根的 `AGENTS.md` → `.agents/skills/` → `docs/spec/` | 本文件的正文、`docs/reference/` |
| **人（理解与决策）** | 本文件 → `docs/reference/` | 直接读规范（太干） |
| **人（改代码）** | `AGENTS.md` + `docs/spec/architecture.md` → 对应领域 skill | 只看 README |

## 两棵树

- **`docs/spec/`——规范**：约束实现，agent 改代码前必读，有权威顺序、有执行器。写下「必须怎样」。
- **`docs/reference/`——解释**：给人读，回答「为什么」「怎么用」「这一版变了什么」。允许过期，
  但必须标 `status` 与 `verified`。

一句话判据：**违反它会不会让检查失败或让用户拿到错的结果？** 会 → spec；不会 → reference。

## 地图

| 想了解 | 读 |
|---|---|
| 现在做到哪了、接下来做什么 | `ROADMAP.md`（as-of 日期为准） |
| 项目做什么、不做什么 | `docs/spec/product.md` |
| 代码怎么分层、什么不能跨层 | `docs/spec/architecture.md` |
| 领域契约（持久化/UI/恢复/任务/兼容/bundle） | `docs/spec/areas/` |
| 为什么界面/宿主/存储这样设计 | `docs/reference/why/` |
| 怎么装、主机/agent 运行时怎么配 | `docs/reference/guides/` |
| 某次验证到底跑了什么 | `docs/reference/receipts/` |
| 已退役治理系统的历史 | `docs/reference/archive/`（只读） |
