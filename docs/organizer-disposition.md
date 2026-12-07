# 未完成整理的显式处置（R3）

日期：2026-12-07。适用范围：本地原型增量、迁移 `0026`，尚未发布部署。验证结果见[项目状态](status.md)。本接口只保存本地处置事实，不发送网盘写请求；对真实执行的处置仍由管理员主动提交。关联契约见[整理统一交接](library-requests.md#整理完成交接r2)、[整理业务契约](inbox-organizer.md)和[原型重设计](prototype-architecture-redesign.md)。

## 语义与资格

普通取消停止后续派发，保留已完成副作用和持久占用，之后可显式恢复。新增 `abandon_remaining` 表示**终止本执行的剩余计划并解除其占用**；它永久关闭本执行的恢复入口，不撤销网盘效果，不将原状态改为 COMPLETED，也不产生完整整理交接。

处置只接受没有 IN_FLIGHT 步骤且尚未 COMPLETED 的受检执行日志。可包含合法连续的 VERIFIED 前缀、剩余 PENDING 或确定 REFUSED；已完成步骤、原计划、journal/hash、取消和失败事实保持不变。PENDING 执行也可处置，但当前 worker 或恢复预约仍持锁时返回忙碌。日志版本与所有身份必须经过原领域还原校验。

mkdir、move、rename 只要还在 IN_FLIGHT，就不能解除占用，包括成功回执已保存但尚未完成效果核验的情况。树暂时未变、旧 SHA1 未命中或没有回执都不能证明请求未发送；没有 mkdir ID 回执时不能从同名目录猜测归属。本接口不接受强制忽略、补写步骤或自选解除范围。

部分 VERIFIED 成果继续由原 journal 和审计保存。后续独立入库观察可以核对实际内容，处置不保证全部内容已经归档或入库。仍有其他未完成整理占用时，对应任务继续被阻止。

## 并发、事务与准入

处置使用与执行/恢复相同的会话锁顺序：原规则 Organizer → 全局 SyncRoots → 原 claims 中稳定排序的 SyncTask。锁忙返回冲突；锁释放前不开放恢复或入库。处置不要求打开整理写开关，也不在事务内调用外部服务。

短事务锁定 execution 行，重新比较调用方提交的 revision/hash，原子执行：

1. 插入独立处置记录，一执行最多一条。
2. 将 execution revision 增加 1，保留原 journal/status/hash。
3. 追加同状态和摘要的审计 checkpoint，其 detail 保存处置快照。

任一步失败全部回滚。revision 增量会拦截处置前已经等待行锁的旧 checkpoint；checkpoint 另拒绝已有处置的执行。恢复预约检查处置事实，数据库恢复控制入口也拒绝关闭的执行。进程启动原本就不自动重放整理写入，重启后同一执行仍不能恢复。

claims 和冻结范围行继续保存。任务准入通过领域恢复验证处置的执行、预演、规则、环境、revision/hash，并核对处置前与关闭修订的审计依据，才忽略这一个执行的占用。记录损坏、摘要或审计不匹配时拒绝准入；单纯存在一条处置 SQL 行不足以解除占用。历史候选按 128 条分页核验，避免一次载入全部执行日志。

## 管理接口

`POST /api/v1/organizer/executions/{id}/disposition` 使用现有管理 Bearer 或浏览器会话授权；浏览器写请求要求 CSRF 和同源校验。

```json
{"kind":"abandon_remaining","expected_revision":5,"expected_journal_hash":"<当前 journal 的 64 位小写十六进制摘要>"}
```

请求只接受上述三个字段。`expected_revision` 为非负整数；摘要必须匹配当前记录。GET execution、执行历史和预演中的 execution 均返回 `journal_hash` 与独立 `disposition`（未处置为 null），原 `revision` 仍以十进制字符串显示。200 返回 execution_id 和处置快照；快照 version=1，包含处置类型、执行/预演/规则身份、环境、expected_revision、closed_revision 和 journal_hash。记录时间由数据库与审计保存。

| 情况 | 响应 |
| --- | --- |
| 非法类型、摘要格式、修订或未知字段 | 400 |
| 管理授权缺失/无效；浏览器 CSRF/同源失败 | 401 / 403 |
| execution 不存在 | 404 |
| worker、恢复或任务会话锁忙 | 409 `organizer_busy` |
| 当前或已处置记录与请求 revision/hash 不匹配 | 409 `organizer_revision_changed` |
| 存在 IN_FLIGHT 或已 COMPLETED | 409 `organizer_disposition_ineligible` |
| 对已处置执行提交恢复（写开关开放时） | 409 `organizer_disposed` |

同一原 expected_revision/hash 重复处置返回原快照，不再次增加修订或审计；不同修订/摘要不能覆盖原事实。写开关关闭时恢复仍首先按既有写入门禁拒绝。

处置入口包括管理 API 和迁移 0027 批次的控制台“终止剩余计划”按钮。退役规则仍允许此无远端写入处置。处置后显示“剩余计划已显式终止”，保留步骤和原状态，隐藏取消/恢复操作。

## 数据与恢复

`organizer_execution_dispositions` 以 execution_id 为主键和限制性外键；预演、规则继续由原 execution 的限制性引用保存。字段为 expected_revision、closed_revision（必须为 expected+1）、journal_hash、受检 JSON 快照、created_at。处置记录由业务入口一次写入，不提供修改或撤销接口；原 claims 和日志不删除。

备份清单纳入迁移 0026 的表计数。只读恢复核验先按实际迁移版本选择表，再恢复原日志与处置绑定、校验审计和无在途资格；旧 schema 不要求存在新表。还原到处置前的时间点仍保留当时占用，不能从当前文件树反推历史处置。数据库恢复不会撤销已发生的网盘变更。

本接口仍不解决未知写入的业务核对与人工处置或恢复写入准入。迁移 0027 的任务/规则退役与有界明细保留见[专题](resource-lifecycle.md)，它们不解除未知占用。
