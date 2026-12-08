<!--
标题写成 "<area>: <用户现在能得到什么>"：不含 issue 号、不含 feat:/fix:、不含 emoji、不写 WIP。
这个标题会进入 merge commit message（具体标题/正文取决于宿主 merge-message 设置），要能单独读懂。
本文件由 crafty 生成，属于框架（framework）：刷新时按当前模板重渲染；项目特有的评审要求写到
CONTRIBUTING.md，不要改本模板。
-->

## 改了什么

用新人能懂的话写：这是什么、给谁用、之前是什么行为、现在是什么行为。链接相关 issue。

## 声明（机器读取，这些标签名必须原样保留）

Fixes #N

<!-- 整行三选一：
     Fixes #123   ← 这个 PR 修好并关闭该 issue
     Refs #123    ← 相关但不关闭
     No issue     ← 确实没有对应 issue（这是检查器的合法出口，不是省事的理由）
     检查失败会提示 "missing a reference line: write `Fixes #<n>` (or `Refs #<n>`, or `No issue`)"。
     误报时写 No issue，不要删掉这一行。 -->

Spec change: no

<!-- 整行二选一：
     Spec change: no
     Spec change: yes — docs/spec/<path>
     yes 必须写 docs/spec/ 下已存在的具体路径，且那个文件必须在本次 diff 里被修改；
     缺行时提示 "missing `Spec change:` line: write `Spec change: no` or `Spec change: yes — docs/spec/<path>`"。 -->

Evidence: <what you ran or saw>

<!-- Evidence: 后面必须非空，写实际跑的命令和看到的结果，不要只写 "tests pass"。
     - 可见 UI 改动：在本描述里贴截图或录屏（diff 里的图片不算）。
     - 性能、算法、数值：改动前后各一组数字，写清测量方式。
     - 后端、CLI、库：贴命令和输出里的关键几行。
     - 纯文档：写你验证了哪些链接或渲染。
     缺行或占位符会失败："missing `Evidence:` line: write the command you ran or what you observed"
     或 "`Evidence:` is empty or a placeholder: record the command and its result"。
     没运行过就写没运行；未运行不得报告为通过。 -->

Changes a default: no
<!-- 机器读。改变了用户开箱即得的行为（设置/快捷键的默认值、命令或工具的常规用法、界面默认布局）时写
     `Changes a default: yes — <改了什么>, old behaviour kept behind <设置名或格式 legacy 值>`，并等 owner 决定。
     修正错误结果、修 bug、以前无效的输入现在有结果、默认关闭的新选项、CI/工具配置：都写 `no`，并在同句说明。
     `.crafty.json` `pr_rules.required` 含这一行时，缺行或空值会让 pr 检查失败。 -->

Spec: R-<0000>
<!-- 这条 PR 实现的需求编号（docs/spec/product.md 里的四位 R-0001）。没有对应需求就写 `Spec: none`；
     机器读这行，用来做"需求 → PR → 测试 → 验收"的追踪。 -->

Gate change: no
<!-- 机器读。改动 CI、测试、docs/spec 规则、tools/ 或分支保护时写 `Gate change: yes` 并等 owner 批准。
     自动合并会拒绝带 `Gate change: yes` 或命中 gate 路径而未经批准的 PR。 -->

<!-- 仅当 `/crafty` 刷新 re-copy 某个 generated 树时使用：写 `Re-vendor: .agents/skills/gitea/`（逗号分隔可多个）。 -->

## 评审者须知

- 一个 PR 只做一件事；描述里需要写 "and" 时，拆成两个 PR。
- 没做完先开 draft；标 ready for review 后 CI 与评审才开始。任务收尾是合并决策：Merge gate + auto_merge
  都过时由确定性 gate 合并；被拒绝时 gate 留下 `crafty:merge-request` 评论交 owner 决策，agent 不凭自己判断合并。
- 改动前的失败证据、改动后的结果各一句，比描述过程有用。

## 2.0 段落（仅在 workflow.enabled=true 时使用）

<!-- crafty:section spec -->
**规格**：<docs/spec/... 或 issue 链接>

<!-- crafty:section plan -->
**方案**：<issue 的 planner plan 评论链接>

<!-- crafty:section risk -->
**风险**：<low|medium|high；高风险路径>

<!-- crafty:section evidence -->
**证据**：<命令、结果、当前 head SHA>
