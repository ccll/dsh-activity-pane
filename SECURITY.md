# 安全策略（dsh-activity-pane）

## 报告漏洞

**不要在公开 issue 里报告安全问题。** 用以下渠道：

- GitHub 私密漏洞报告（Security Advisories）：https://github.com/ccll/dsh-activity-pane/security/advisories/new

请在报告里写：受影响版本（npm 版本与 DSH 宿主版本）、复现步骤、影响范围、是否已公开。我们会在
7 个工作日内确认。

## 支持范围

| 版本 | 是否接受安全修复 |
|---|---|
| 最新 minor（当前 0.22.x） | 是 |
| 上一个 minor | 仅严重问题 |
| 更早 | 否，请先升级 |

## 我们会做什么

- 确认后在私密渠道修复，发布新版本，并在 release notes 里公开致谢（除非你要求匿名）。
- 不要求你签署任何协议；不提供赏金。

## 不在范围内

- 依赖项的已知问题：请直接报给上游项目；本项目的 `node tools/xtask.mjs licences` 只覆盖许可证，
  不做漏洞扫描。
- 需要物理接触设备的攻击；宿主 DSH 自身的安全问题请报给 DSH 项目。
- 我们无法复现的、缺少版本与复现步骤的报告。
