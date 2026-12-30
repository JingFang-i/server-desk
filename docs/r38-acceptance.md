# R38 仅高危转人工审批与任务执行/AI 审查可视化

## 变更概述

1. **审批档位 `ApprovalThreshold`**：在原有「保守模式（`manual_all`）」与「低风险只读查询免审（`low_risk_query`）」基础上，新增「仅高危命令转人工审批（`dangerous_only`）」。
   - 默认仍保持保守模式，旧配置无 `approvalThreshold` 字段时由 `lowRiskManualApproval` 自动推导，完全向后兼容。
   - 开启「仅高危命令转人工审批」前必须阅读风险提示与免责声明并显式确认；停用再重新启用 AI 审查时需重新确认。
   - 上下文依赖规则（`curl`、`wget`、`tar -x`、`pip install`、`npm install -g`、`systemctl restart`）在「仅高危」模式下不再跳过 AI 直接弹审批卡，而是交由 AI 审查；经 AI 确认 `allow` + `low` 且通过本机危险构造检查后自动放行。
   - 本机硬边界永不放宽：硬黑名单、`.env`/`.pem`/`~/.ssh`、严格分组、破坏性规则（`rm -rf`、`mkfs`、`dd`、`kill` 等）、自定义审批规则、管道送解释器执行（`curl | sh`）、命令替换、提权、非临时路径写入重定向（仅放行 `/dev/null`、`/tmp/...`、`/var/tmp/...` 无 `..`），以及 `destructive`/`credential`/`privilege` 风险类别和任何审查降级/超时/截断。
   - SSH 下发前二次核验配置世代号 `danger_only_generation`、严格分组和本机安全边界，防止等待期间配置变更竞态。
2. **任务执行与 AI 审查全过程可视化**：
   - 后端新增 `task_trace.rs` 发射器，向已解锁主窗口发送脱敏且限长的 `task-stage` 实时阶段事件（`gate` / `static_guard` / `ai_review` / `approval` / `execute` / `finish`）。
   - `ai_review_log` 增量迁移 `request_id` 列与索引 `idx_review_request`，新增 IPC 命令 `ai_review_by_request`。
   - 前端「任务中心」新增 `TaskPipeline.vue`：5 阶段横向可视化流程图（支持点击节点聚焦阶段、运行中脉冲指示、批量执行进度条）、AI 审查过程透视卡片（`静态判定 → AI 判定·风险等级 → 最终决策`、策略徽章、模型/耗时/Token/调用次数与截断重试、脱敏命令摘要、判定理由和风险类别标签）以及实时阶段轨迹时间线。
   - 任务列表项增加 5 点迷你阶段指示条与运行中实时阶段标签；底部活动栏运行中同步展示当前阶段标题。
   - 历史任务（从审计日志跳转）即使无实时阶段事件，也可从 `audit_log` + `ai_review_log` 自动还原完整流水线与审查透视卡片。

## 验收用例

| 场景 | 预期 |
| --- | --- |
| 旧配置升级 | 默认不开启「仅高危命令转人工审批」，既有行为不变。 |
| 开关确认流程 | 打开「仅高危命令转人工审批」弹窗显示边界说明与免责声明；取消/Esc 不改变状态；确认后需点「保存 AI 审查配置」才生效；重开 AI 审查需重新确认。 |
| `curl` 健康检查（仅高危模式） | 静态标记为上下文规则后先送 AI 审查；AI 返回 `allow`/`low` 时直接执行并跳过人工审批，审计标记 `:ai_cleared`。 |
| `curl ... | sh` / `rm -rf` / `.env` / 严格分组 | 即使模型误判 `allow`/`low`，仍由本机兜底拦给人工或拒绝。 |
| 实时阶段可视化 | AI 审查中任务列表与底部活动栏显示 `AI 审查中` / `模型推理中`；打开任务详情可实时看到 5 阶段连线图状态切换与 AI 审查过程卡。 |
| 批量执行进度 | 批量任务在「远端执行」节点下方显示 `已完成 X / Y 台` 进度条。 |
| 历史任务回放 | 从审计日志跳转任务中心时，自动拉取 `ai_review_by_request` 并还原 5 阶段流程与审查决策详情。 |

## 回归命令

```bash
cargo check --locked --workspace
cargo test --locked --workspace
python3 apps/desktop/scripts/check_vue_imports.py
cd apps/desktop && pnpm build
cd apps/desktop && NODE_PATH="$(npm root -g)" node scripts/check_desktop_ui.mjs
```
