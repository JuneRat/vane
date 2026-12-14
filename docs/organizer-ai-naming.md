# 整理命名方案与 AI 兜底

日期：2026-12-15。当前增量实现的契约；真实接口验收与部署结果见[项目状态](status.md)。现有整理、字幕、远端写入与入库交接继续遵守[整理契约](inbox-organizer.md)。

## 首版范围

每条整理规则使用一个可编辑命名方案；不同类型使用独立收件箱。保留文件夹/视频名双正则管道，命名成功且满足方案验收条件时直接使用正则。仅主视频命名失败、命名结果不满足方案、文件夹命名歧义或无效名称进入 AI；目标占用、计划冲突、无合格主视频、字幕冲突、扫描不完整和权限错误不进入 AI。

AI 只提取输入名称中的字段，不具备网盘写能力。Vane 本地渲染文件夹与视频基名、保留原扩展名，沿用精确字幕绑定和唯一字幕回退。多视频整组必须具有一致的文件夹和互不冲突的名称。不同影片合集、无法确定的字幕、杂项保持人工处理或原地保留。当前写开关、KEEP 和恢复门控不因 AI 开启而改变。

流程为完整扫描 → 正则与方案验收 → 按目录组批量 AI → 字段依据检查与模板渲染 → 原有名称/字幕/目标/执行资格检查 → 不可变预演 → 显式执行 → 原有持久入库与逐实例媒体刷新。

## 规则配置

控制台的「按编号整理」和「沿用目录名和视频名」只替换改名步骤和目录回退设置。番号和标题方案单独用于验收与 AI 提取，载入方案不会自动开启 AI。自定义字段和模板收起后仍然生效。

`OrganizerRuleConfig` 保持配置版本 2，新增可选 `naming_profile` 和默认 false 的 `ai_fallback_enabled`。未配置方案时沿用现有行为；AI 开关为 true 时必须具有有效方案。

方案字段：

| 字段 | 契约 |
| --- | --- |
| `name` | 方案名称，1–128 字节 |
| `instructions` | 命名说明，最多 4096 字节；不覆盖本地校验 |
| `fields` | 1–8 个不同字段名，每个 1–32 个 ASCII 字母、数字或下划线 |
| `required_fields` | 必填字段名子集，缺省为空；AI 返回空必填字段拒绝 |
| `folder_template` / `filename_template` | 最多 1024 字节，使用 `{字段名}`；无脚本求值，不含扩展名 |
| `folder_pattern` / `filename_pattern` | 可选验收正则，最多 256 字节；正则和 AI 最终输出共用；完整匹配须显式写锚点 |

控制台提供番号和标题的可编辑示例；字段与必填字段支持按逗号逐个键入，必填字段可以清空，编辑过程的未完成字段留待保存时校验。没有引擎内置番号、年份、版本后缀或纯数字黑名单。标题 `1917` 等数字名称可以合法通过用户方案；四位数字不自动视为发行年份。扩展名不会参与模型命名或由模型修改。

```json
{
  "naming_profile": {
    "name": "番号",
    "instructions": "只提取原名称中的番号，不猜测",
    "fields": ["code"],
    "required_fields": ["code"],
    "folder_template": "{code}",
    "filename_template": "{code}",
    "folder_pattern": "^[A-Z]+-[0-9]+$",
    "filename_pattern": null
  },
  "ai_fallback_enabled": true
}
```

## 接口配置与外部请求

每条规则默认关闭 AI。启用后从服务列表选择一个具体配置版本，保存为 `ai_provider_version`。手动预演与显式重试只向该版本发送必要名称，定时检查和样本试跑不调用模型。首次使用旧规则、接口被删除或重新保存后，必须重新选择。未绑定或版本失效时记录 `provider_unconfigured`。接口离线、拒绝或缺少有效依据时保留待处理项，允许人工命名，不会改投其他服务。

默认 `ai_allow_external=false`。仅本地模式允许回环 IP、IPv4 私网地址和 IPv6 唯一本地地址。其他地址返回 `provider_not_local`，不发送请求。域名、localhost 和 Docker 服务名需要显式允许外部服务并选择接口。容器内的回环地址指向容器自身，NAS 上的模型可填写可信局域网 IP。客户端禁用系统代理和 HTTP 重定向。地址限制只约束 Vane 的直接连接，管理员仍需确认所选服务不会向外转发数据。

管理接口 `GET/PUT/DELETE /api/v1/settings/organizer-ai` 沿用管理员认证、同源校验和 no-store。GET 的 `providers` 列出已配置的服务，包括编号、版本、地址、模型、输出模式、`local` 和 `api_key_configured`，顶层字段展示服务 1。PUT 使用 `{slot,expected_version,endpoint,model,api_key,response_mode}`，DELETE 使用 `{slot,expected_version}`。服务编号为 1–8，省略时使用 1。各服务独立校验配置 UUID。首次配置或更换地址须输入密钥，同地址同版本可用 `api_key:null` 保留原密钥。保存不发送测试请求。

`endpoint` 是完整 Chat Completions 地址；仅支持 HTTP/HTTPS，不接受 URL 用户名、密码、查询串或片段。配置整体以现有主密钥加密，AAD 使用设置 UUID 与独立 `organizer_ai` 域，存于 `application_settings` 的 `organizer_ai` 和 `organizer_ai_2` 至 `organizer_ai_8`；备份必须保留配套密钥。`verify-restore` 逐项只读解密并验证所有已配置服务，错误密钥或设置 UUID 不接受，不创建 HTTP 客户端或发送测试请求。

`response_mode` 默认 `json_schema`，发送 `json_schema + strict:true`，保留嵌套 `anyOf`。管理员可以显式选择 `json_object`，仅发送 `response_format:{"type":"json_object"}`，并在系统提示中给出 JSON 要求、完整结构和示例。两种模式共用本地严格反序列化、字段/原文依据/模板/整组校验；不接受自由文本或 Markdown 包裹，不自动切换模式或重试。输出模式加密保存并纳入提示摘要。OpenAI 官方结构化输出支持嵌套 `anyOf`；兼容服务支持范围不能据此推断。DeepSeek 官方 JSON 模式要求明确 JSON 提示和示例，也说明可能出现空内容，Vane 将其结算为格式失败。官方依据见 [OpenAI Structured Outputs](https://developers.openai.com/api/docs/guides/structured-outputs)、[DeepSeek JSON Output](https://api-docs.deepseek.com/guides/json_mode)。

请求仅包含必要的下载目录名、视频词干和只读扩展名。目录/视频用批次内短 ID 关联，本地保持与真实对象 ID 的映射；不发送账号凭据、文件内容、网盘对象 ID、pickcode 或播放地址。已冻结的 AI/人工候选作为组内只读约束，重试不覆盖它们。

每批最多 15 个主视频，目录组不可拆开；单组超过上限转待处理。单批命名输入最多 16 KiB、响应最多 256 KiB；一次最多三批，余项以 `batch_limit` 保留供显式重试。连接上限 5 秒、完整请求上限 20 秒，禁止重定向。网络、限流、鉴权、拒绝、截断、格式错误分别保存安全原因；非成功 HTTP 响应不读取错误正文，不记录原始上游错误或签名地址。首版不自动重复收费请求，失败由管理员显式重试。

模型返回每视频的 `id/status/fields`，三个键必须存在，`status` 仅接受 `ok/unknown`，`status=unknown` 时字段为空；字段为 `{value,evidence}`，非空值的 evidence 为 `{source_id,quote}`。拒绝未知字段、未知或重复关联 ID，缺项与 unknown 保留待处理；其他有效目录组可保存候选。`message.refusal` 缺省、null 或空字符串不构成拒答；非空字符串才结算为 `provider_refused`，拒答正文不回显。

## 显式接口测试

`POST /api/v1/settings/organizer-ai/test` 接受与 PUT 相同的草稿及 `expected_version`，请求体上限 16 KiB，沿用管理认证、同源/CSRF 和 no-store。首次测试需要草稿密钥；已有配置时 `api_key:null` 只复用对应版本密钥。接口对当前草稿发送一次固定合成样例 `VANE-123.mp4`，使用选定输出模式及实际本地命名校验。它不保存配置、候选或计划，不读取真实文件名、不访问网盘，可能产生模型费用。控制台提供“测试 AI 接口”按钮，测试期间禁止重复提交；修改草稿后清除旧回执，测试不消费未保存草稿。

回执为 `{ok,response_mode,http_status,issue,settings_version}`；`issue` 是安全诊断或 null，不返回模型正文、候选、密钥或上游错误。收到上游响应时保留数字 HTTP 状态；发送失败时状态为空。上游失败以管理 HTTP 200、`ok:false` 表达。输入/认证/配置版本错误使用管理错误状态；测试前后核对持久配置版本，换代后拒绝结果（409）。每进程最多一个在途测试，发起至少间隔 5 秒，冲突分别返回 429 `ai_test_busy/ai_test_limited`。没有自动探活、后台探活或收费重试。

## 安全诊断

命名失败与测试失败共用 `{code,http_status?}`。400/422 为 `provider_bad_request`，401/403 为 `provider_auth`，404 为 `provider_not_found`，429 为 `provider_rate_limit`，5xx 为 `provider_unavailable`，其他非成功状态为 `provider_rejected`。400 不从不可信正文猜测 Schema 不支持；管理员依据选定模式、HTTP 状态和服务能力排查。成功 HTTP 后的拒答、截断、空内容和无效结构仍保留该 HTTP 状态，不能将 HTTP 200 推断为命名成功。控制台仅显示本地安全说明和合法数字状态。

## 本地依据与整组校验

字段必须引用本组原文件名或下载目录名中的精确片段。允许 Unicode NFC、大小写、分隔符规范化，例如 `abc123 → ABC-123`；不接受无原文依据的标题、年份、番号或语义缩写。空可选字段必须无依据。任意字母缩写转换、外部补全、翻译不属于首版，必要时人工修改。

模板只读取方案声明的全部字段；必填字段非空。模板输出再检查名称合法性、方案正则与原有全组约束。字段理由由本地来源片段表达，不以模型 confidence 或自由文本 reason 证明正确。

有效成员候选可以保存，但不代表整组可执行。任何成员缺失、文件夹不一致、视频或字幕重名、目标存在或改名依赖不满足，整项继续阻断。人工修改可以替换某视频的候选，仍保留源身份和字幕关系。

## 冻结、编辑与恢复

预演快照新增 `naming_candidates` 与 `naming_issues`。`naming_issues` 按目录源 ID 保存安全诊断对象，替代首版字符串值；code 仅接受 1–64 位小写字母/下划线，HTTP 状态须在 100–599 内，诊断参与不可变计划摘要。当前开发格式不维护旧非空字符串诊断兼容；同 schema 替换前只读检查现存快照，不改写旧 hash 或数据制造兼容。候选绑定源视频 ID、最终名称、来源、结构化字段、原文依据、模型及提示摘要；人工候选无 AI 字段/模型/摘要。恢复通过领域入口重新校验并计算同一计划摘要，零 AI 请求。执行器仍从受检计划重建命令，执行前复核完整源/目标事实，不只检查路径或 revision。

`POST /api/v1/organizer/runs/{id}/naming` 接受：

```json
{
  "plan_hash": "原预演摘要",
  "edits": [{"file_id":"100","folder_name":"影片","file_stem":"影片-CD1"}],
  "retry_ai": false
}
```

每次修改/重试生成新的 run 与不可变摘要；旧预演仍可读取，返回 `superseded_by`，但不能再执行或修改。旧计划替代标记存于现有 `stats_json`；新计划保存、旧计划替代、已消费检查在同一短事务完成，执行创建也锁定同一预演记录。网络不在事务内。

规则变化、旧 hash、已消费或已替代计划均拒绝。规则级会话锁避免并发修改/执行；接口配置换代后不接受旧调用的结果。已保存的人工候选自然锁定，AI 重试只补缺失项。页面显示候选来源、原文依据、未完成原因及字幕关系；未保存改动有离开保护，并阻止执行原预演，必须先保存为新预演。

## 入库与媒体职责

本增量复用现有完成交接和媒体域，不创建六阶段总状态机，不将刷新受理、发现或预热推断为实测可播放。发现仍须核对原绑定库、路径和媒体源；预热未启用如实显示，播放验证单独表达。未知远端写入继续依原 journal 核验，不重新调用 AI 或盲目重放移动/改名。

## 尚未覆盖的范围

真实 AI 服务的模型/结构化输出兼容性、真实命名样本质量及明确授权对象的实际改名归档仍需独立验收。混合收件箱自动选择方案、合集拆分、自动执行、纠偏样本学习、自由语义映射和容量优化后置。当前离线验证不扩大真实网盘授权，也不代表自动清理或目标容量通过。
