import type { AuditEntry, ReviewEntry } from "./index";
import type { ActivityItem, TaskStageEvent } from "../stores/activity";
import { reviewIssue, reviewVerdict } from "./review";

export type PipelineStageId = "gate" | "static_guard" | "ai_review" | "approval" | "execute";
export type PipelineStatus = "pending" | "running" | "passed" | "warn" | "blocked" | "skipped" | "failed";

export interface PipelineNode {
  id: PipelineStageId;
  label: string;
  status: PipelineStatus;
  badge: string;
  summary: string;
  ts?: string;
  progress?: { completed: number; total: number };
}

export interface ReviewVisualSnapshot {
  live: boolean;
  status: PipelineStatus;
  staticVerdict: string;
  aiVerdict: string;
  finalVerdict: string;
  risk: string;
  categories: string[];
  model: string;
  reason: string;
  errorCode: string;
  latencyMs: number | null;
  tokensIn: number;
  tokensOut: number;
  attempts: number;
  tokenBudget: number;
  budgetRetried: boolean;
  cached: boolean;
  policyMode: string;
  threshold: string;
  commandDigest: string;
  ts?: string;
}

const STAGE_DEFS: { id: PipelineStageId; label: string }[] = [
  { id: "gate", label: "接入校验" },
  { id: "static_guard", label: "静态规则" },
  { id: "ai_review", label: "AI 审查" },
  { id: "approval", label: "人工审批" },
  { id: "execute", label: "远端执行" },
];

const RISK_LABELS: Record<string, { label: string; type: "success" | "warning" | "error" | "default" }> = {
  low: { label: "低风险", type: "success" },
  medium: { label: "中风险", type: "warning" },
  high: { label: "高风险", type: "error" },
  critical: { label: "极高风险", type: "error" },
};

const CATEGORY_LABELS: Record<string, string> = {
  destructive: "破坏性",
  credential: "凭据",
  network: "网络",
  privilege: "权限",
  service: "服务",
  data: "数据",
  unknown: "未知",
};

const POLICY_LABELS: Record<string, string> = {
  low_risk_auto: "低风险免审·自动放行",
  danger_only_auto: "仅高危策略·自动放行",
  ai_cleared: "AI 核验通过·已免审",
  mandatory: "硬规则强制审批",
  unconfirmed: "未确认安全·转人工",
};

const THRESHOLD_LABELS: Record<string, string> = {
  manual_all: "保守模式",
  low_risk_query: "低风险免审",
  dangerous_only: "仅高危转人工",
};

export function riskMeta(risk: string) {
  return RISK_LABELS[risk] ?? { label: risk || "未评级", type: "default" as const };
}

export function categoryLabel(cat: string) {
  return CATEGORY_LABELS[cat] ?? cat;
}

export function policyLabel(mode: string) {
  return POLICY_LABELS[mode] ?? "";
}

export function thresholdLabel(threshold: string) {
  return THRESHOLD_LABELS[threshold] ?? "";
}

function defaultBadge(status: PipelineStatus, id: PipelineStageId): string {
  switch (status) {
    case "running": return id === "approval" ? "待处理" : "进行中";
    case "passed": return "通过";
    case "warn": return "需确认";
    case "blocked": return "已拦截";
    case "skipped": return "已跳过";
    case "failed": return "失败";
    default: return "未经过";
  }
}

function parseMetaProgress(meta?: Record<string, unknown>): { completed: number; total: number } | undefined {
  if (!meta) return undefined;
  const total = typeof meta.total === "number" ? meta.total : null;
  const completed = typeof meta.completed === "number" ? meta.completed : null;
  if (total != null && total > 0 && completed != null) {
    return { completed: Math.min(completed, total), total };
  }
  return undefined;
}

function str(val: unknown): string {
  return typeof val === "string" ? val : "";
}

function num(val: unknown): number {
  return typeof val === "number" && Number.isFinite(val) ? val : 0;
}

export function buildReviewSnapshot(
  liveStages: TaskStageEvent[],
  reviewRecords: ReviewEntry[],
): ReviewVisualSnapshot | null {
  const latestReview = reviewRecords[reviewRecords.length - 1];
  const liveReviewEvents = liveStages.filter(ev => ev.stage === "ai_review");
  const latestLive = liveReviewEvents[liveReviewEvents.length - 1];

  if (latestReview && (!latestLive || latestLive.status !== "running")) {
    const status: PipelineStatus =
      latestReview.aiVerdict === "skipped"
        ? "skipped"
        : latestReview.error || latestReview.aiVerdict === "error"
          ? "failed"
          : latestReview.finalVerdict === "blocked"
            ? "blocked"
            : latestReview.finalVerdict === "allow"
              ? "passed"
              : "warn";
    return {
      live: false,
      status,
      staticVerdict: latestReview.staticVerdict,
      aiVerdict: latestReview.aiVerdict,
      finalVerdict: latestReview.finalVerdict,
      risk: latestReview.risk,
      categories: latestReview.categories ?? [],
      model: latestReview.model,
      reason: latestReview.reason,
      errorCode: latestReview.error,
      latencyMs: latestReview.latencyMs,
      tokensIn: latestReview.tokensIn,
      tokensOut: latestReview.tokensOut,
      attempts: latestReview.attempts,
      tokenBudget: latestReview.tokenBudget,
      budgetRetried: latestReview.budgetRetried,
      cached: latestReview.cached,
      policyMode: str(latestLive?.meta?.policyMode),
      threshold: str(latestLive?.meta?.threshold),
      commandDigest: latestReview.commandDigest,
      ts: latestReview.ts,
    };
  }

  if (!latestLive) return null;
  const meta = latestLive.meta ?? {};
  return {
    live: latestLive.status === "running",
    status: latestLive.status,
    staticVerdict: str(meta.staticVerdict) || "allow",
    aiVerdict: str(meta.aiVerdict) || (latestLive.status === "running" ? "running" : ""),
    finalVerdict: str(meta.finalVerdict),
    risk: str(meta.risk),
    categories: Array.isArray(meta.categories) ? meta.categories.filter((c): c is string => typeof c === "string") : [],
    model: str(meta.model),
    reason: latestLive.summary || (str(meta.errorCode) ? reviewIssue(str(meta.errorCode)) : ""),
    errorCode: str(meta.errorCode),
    latencyMs: typeof meta.latencyMs === "number" ? meta.latencyMs : null,
    tokensIn: num(meta.tokensIn),
    tokensOut: num(meta.tokensOut),
    attempts: num(meta.attempts) || num(meta.attempt),
    tokenBudget: num(meta.tokenBudget),
    budgetRetried: meta.budgetRetried === true,
    cached: meta.cached === true,
    policyMode: str(meta.policyMode),
    threshold: str(meta.threshold),
    commandDigest: "",
    ts: latestLive.ts,
  };
}

export function buildTaskPipeline(input: {
  task?: ActivityItem;
  liveStages: TaskStageEvent[];
  auditRecords: AuditEntry[];
  reviewRecords: ReviewEntry[];
}): PipelineNode[] {
  const { task, liveStages, auditRecords, reviewRecords } = input;
  const nodes: Record<PipelineStageId, PipelineNode> = {
    gate: { id: "gate", label: "接入校验", status: "pending", badge: "未经过", summary: "" },
    static_guard: { id: "static_guard", label: "静态规则", status: "pending", badge: "未经过", summary: "" },
    ai_review: { id: "ai_review", label: "AI 审查", status: "pending", badge: "未经过", summary: "" },
    approval: { id: "approval", label: "人工审批", status: "pending", badge: "无需审批", summary: "" },
    execute: { id: "execute", label: "远端执行", status: "pending", badge: "未执行", summary: "" },
  };

  // 1. 先从历史审计与审查日志回填（保证历史回放完整可用）
  if (auditRecords.length || reviewRecords.length) {
    nodes.gate.status = "passed";
    nodes.gate.badge = "通过";
    nodes.gate.summary = "已受理请求";
  }

  const latestReview = reviewRecords[reviewRecords.length - 1];
  if (latestReview) {
    if (latestReview.staticVerdict === "blocked") {
      nodes.static_guard = { id: "static_guard", label: "静态规则", status: "blocked", badge: "已拦截", summary: "命中本机硬规则拦截", ts: latestReview.ts };
    } else if (latestReview.staticVerdict === "approval") {
      nodes.static_guard = { id: "static_guard", label: "静态规则", status: "warn", badge: "需确认", summary: "命中静态审批规则", ts: latestReview.ts };
    } else {
      nodes.static_guard = { id: "static_guard", label: "静态规则", status: "passed", badge: "通过", summary: "未命中拦截规则", ts: latestReview.ts };
    }
    const aiStatus: PipelineStatus =
      latestReview.aiVerdict === "skipped"
        ? "skipped"
        : latestReview.error || latestReview.aiVerdict === "error"
          ? "failed"
          : latestReview.finalVerdict === "blocked"
            ? "blocked"
            : latestReview.finalVerdict === "allow"
              ? "passed"
              : "warn";
    nodes.ai_review = {
      id: "ai_review",
      label: "AI 审查",
      status: aiStatus,
      badge: latestReview.cached ? "缓存命中" : reviewVerdict(latestReview.aiVerdict).label,
      summary: latestReview.reason || reviewIssue(latestReview.error) || "",
      ts: latestReview.ts,
    };
  }

  const reqAudit = auditRecords.find(r => r.action === "mcp_approval_requested");
  const grantAudit = auditRecords.find(r => r.action === "mcp_approval_granted");
  const denyAudit = auditRecords.find(r => r.action === "mcp_approval_denied");
  const useGrant = auditRecords.find(r => r.action === "command_grant_use");
  if (useGrant) {
    nodes.approval = { id: "approval", label: "人工审批", status: "passed", badge: "长期授权", summary: "已复用保存的长期命令授权", ts: useGrant.ts };
  } else if (grantAudit) {
    nodes.approval = { id: "approval", label: "人工审批", status: "passed", badge: "已批准", summary: "人工批准执行", ts: grantAudit.ts };
  } else if (denyAudit) {
    nodes.approval = { id: "approval", label: "人工审批", status: "blocked", badge: "已拒绝", summary: "人工拒绝执行", ts: denyAudit.ts };
  } else if (reqAudit) {
    nodes.approval = {
      id: "approval",
      label: "人工审批",
      status: task?.running ? "running" : "warn",
      badge: task?.running ? "待审批" : "已发起",
      summary: reqAudit.outcome,
      ts: reqAudit.ts,
    };
  } else if (latestReview?.staticVerdict === "approval" && latestReview.finalVerdict === "allow") {
    nodes.approval = { id: "approval", label: "人工审批", status: "skipped", badge: "已自动免审", summary: "AI 确认安全，已跳过人工审批", ts: latestReview.ts };
  }

  const execAudit = auditRecords.find(r =>
    ["mcp_exec_command", "mcp_exec_batch", "mcp_write_file", "mcp_read_file", "mcp_upload_file", "mcp_append_file", "mcp_restore_file", "ssh_exec"].includes(r.action),
  );
  if (execAudit) {
    nodes.execute = {
      id: "execute",
      label: "远端执行",
      status: execAudit.ok ? "passed" : execAudit.resultStatus === "timeout" ? "warn" : execAudit.resultStatus === "rejected" ? "blocked" : "failed",
      badge: execAudit.ok ? "成功" : execAudit.resultStatus === "timeout" ? "超时" : execAudit.resultStatus === "rejected" ? "未执行" : "失败",
      summary: execAudit.outcome,
      ts: execAudit.ts,
    };
  } else {
    const aiReviewAudit = auditRecords.find(r => r.action === "ai_review");
    if (aiReviewAudit && !latestReview) {
      const lower = aiReviewAudit.outcome.toLowerCase();
      nodes.ai_review = {
        id: "ai_review",
        label: "AI 审查",
        status: lower.includes("degraded") ? "failed" : lower.includes("skipped") ? "skipped" : lower.includes("deny") ? "blocked" : "passed",
        badge: lower.includes("degraded") ? "降级" : lower.includes("skipped") ? "未送审" : "已审查",
        summary: aiReviewAudit.outcome,
        ts: aiReviewAudit.ts,
      };
    }
  }

  // 2. 用实时阶段事件覆盖（实时运行中任务精确到当前毫秒状态）
  for (const ev of liveStages) {
    if (ev.stage === "finish") continue;
    const id = ev.stage as PipelineStageId;
    if (!(id in nodes)) continue;
    nodes[id] = {
      id,
      label: nodes[id].label,
      status: ev.status,
      badge: ev.title || defaultBadge(ev.status, id),
      summary: ev.summary,
      ts: ev.ts,
      progress: parseMetaProgress(ev.meta),
    };
  }

  // 3. 若任务已结束且存在未经过的中间节点，保持友好语义
  if (task && !task.running) {
    if (nodes.execute.status === "pending" && task.ok === true) {
      nodes.execute = { ...nodes.execute, status: "passed", badge: "完成", summary: "任务已完成" };
    }
    if (nodes.execute.status === "running") {
      nodes.execute = { ...nodes.execute, status: task.ok ? "passed" : "failed", badge: task.ok ? "完成" : "未成功" };
    }
    if (nodes.approval.status === "running") {
      nodes.approval = { ...nodes.approval, status: task.ok ? "passed" : "failed", badge: task.ok ? "已批准" : "未通过" };
    }
    if (nodes.ai_review.status === "running") {
      nodes.ai_review = { ...nodes.ai_review, status: task.ok ? "passed" : "failed", badge: task.ok ? "已完成" : "已中止" };
    }
  }

  // 4. 按标准 5 阶段顺序返回
  return STAGE_DEFS.map(({ id }) => nodes[id]);
}
