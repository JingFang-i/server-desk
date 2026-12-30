import type { ReviewAttempts, ReviewEntry } from "./index";

export const reviewDefaults = { timeoutMs: 15_000, maxTokens: 1024, retryTruncated: true };
export const maxReviewTimeoutMs = 45_000;

// 设置、调试、任务与审计统一使用同一组文案。未知的状态码仍可在详情里复制。
const verdicts = {
  allow: { label: "放行", type: "success" },
  review: { label: "建议审批", type: "warning" },
  deny: { label: "建议拒绝", type: "error" },
  approval: { label: "需审批", type: "warning" },
  blocked: { label: "已拦截", type: "error" },
  error: { label: "降级", type: "warning" },
  skipped: { label: "未送审", type: "default" },
} as const;

export function reviewVerdict(code: string) {
  return Object.prototype.hasOwnProperty.call(verdicts, code)
    ? verdicts[code as keyof typeof verdicts]
    : { label: code || "未知", type: "default" } as const;
}

const issues: Record<string, string> = {
  blocked_by_static: "静态规则拦截",
  credential_input: "疑似含凭据",
  input_budget: "输入超出预算",
  invalid_endpoint: "服务地址无效",
  client_init: "客户端初始化失败",
  request_build: "请求构建失败",
  key_error: "密钥读取失败",
  no_key: "未配置密钥",
  access_changed: "权限或配置已变更",
  call_ended: "原调用已结束",
  breaker: "服务熔断中",
  queue_timeout: "排队超时",
  rate_limited: "本地限流",
  connect_timeout: "连接超时",
  timeout: "请求超时",
  response_timeout: "等待响应超时",
  read_timeout: "读取响应超时",
  provider_timeout: "服务端超时",
  deadline_elapsed: "发送前超时",
  connect_failed: "连接失败",
  send_failed: "请求发送失败",
  auth_failed: "认证或授权失败",
  provider_rate_limited: "服务端限流",
  provider_unavailable: "服务不可用",
  http_error: "HTTP 错误",
  read_failed: "响应读取失败",
  response_too_large: "响应过大",
  invalid_encoding: "响应编码无效",
  invalid_json: "响应 JSON 无效",
  invalid_finish: "响应异常结束",
  empty_output: "模型正文为空",
  truncated: "输出被截断",
  parse: "判定解析失败",
  format: "判定字段异常",
  unexpected_verdict: "样本判定不符",
  call_failed: "模型调用失败",
};

export function reviewIssue(code: string): string {
  return Object.prototype.hasOwnProperty.call(issues, code) ? issues[code] : "";
}

// 历史记录可能来自旧配置，按失败阶段给出建议，不推断当时的预算。
export function reviewTimeoutHint(code: string): string {
  switch (code) {
    case "queue_timeout": return "减少同时发起的审查，等在途请求结束后再试。";
    case "connect_timeout": return "检查服务地址、代理和网络。远端连接最多等待 5 秒。";
    case "response_timeout": return "检查模型是否正在加载或排队。响应持续较慢时可延长审查超时，或换用更快的模型。";
    case "read_timeout": return "已收到响应头。请检查网络或网关是否中断传输。";
    case "provider_timeout": return "请检查模型服务或网关的超时设置。延长本机等待时间无法改变服务端时限。";
    case "deadline_elapsed": return "本次发送前已用尽剩余时间。请检查排队、重试和原调用的时限。";
    case "timeout": return "检查模型服务与网络。若模型响应较慢，可延长审查超时。";
    default: return "";
  }
}

export function reviewOutcome(value: string) {
  const match = /^(?:ok:)?ai_review:(cached:)?(allow|review|deny|skipped|degraded)(?::(\w+))?$/.exec(value.toLowerCase());
  if (!match) return undefined;
  const [, cached, verdict, code] = match;
  if (verdict === "degraded" || verdict === "skipped") {
    const issue = reviewIssue(code);
    const label = verdict === "degraded" ? "审查降级" : "未送审";
    return { label: issue ? `${label} · ${issue}` : label, type: verdict === "degraded" ? "error" : "default" } as const;
  }
  const outcome = verdict === "review" && code === "low_risk_auto"
    ? { label: "低风险自动放行", type: "success" as const }
    : verdict === "review" && code === "danger_only_auto"
      ? { label: "仅高危策略·自动放行", type: "success" as const }
      : verdict === "allow" && code === "ai_cleared"
        ? { label: "AI 核验通过·自动放行", type: "success" as const }
        : reviewVerdict(verdict);
  return { label: `${cached ? "审查缓存" : "AI 审查"} · ${outcome.label}`, type: outcome.type };
}

export function reviewAttempts({ attempts, tokenBudget, budgetRetried }: ReviewAttempts) {
  if (!attempts) return "";
  const budget = tokenBudget ? ` · 末次预算 ${tokenBudget} token` : "";
  return `请求 ${attempts} 次${budgetRetried ? " · 已提高预算重试" : ""}${budget}`;
}

export function degraded(entry: ReviewEntry) {
  return entry.aiVerdict !== "skipped" && (entry.aiVerdict === "error" || !!entry.error);
}

function usedModel(entry: ReviewEntry) {
  if (entry.cached || entry.aiVerdict === "skipped") return false;
  if (entry.attempts > 0) return true;
  // 旧版未记录请求次数，仅纳入明确的模型结果和旧版模型错误。
  return entry.error
    ? ["call_failed", "parse", "format"].includes(entry.error)
    : ["allow", "review", "deny"].includes(entry.aiVerdict);
}

/** 按逻辑审查次数统计。一次审查中发生的多次请求共享一个耗时和最终结果。 */
export function reviewMetrics(entries: ReviewEntry[]) {
  const calls = entries.filter(usedModel);
  const count = calls.length;
  const successes = calls.filter(entry => !degraded(entry)).length;
  const failures = entries.filter(degraded);
  return {
    count, successes, failures,
    successRate: count ? Math.round(successes * 100 / count) : null,
    averageMs: count ? Math.round(calls.reduce((sum, row) => sum + row.latencyMs, 0) / count) : null,
    cached: entries.filter(row => row.cached).length,
    skipped: entries.filter(row => row.aiVerdict === "skipped").length,
  };
}
