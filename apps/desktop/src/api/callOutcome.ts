/** MCP 回执、悬浮窗活动与审计共用的终态文案。 */
const outcomes = {
  success: { label: "已完成", type: "success" },
  failed: { label: "执行失败", type: "error" },
  timeout: { label: "已超时", type: "warning" },
  unknown: { label: "远端结果未知", type: "warning" },
  rejected: { label: "已拒绝", type: "error" },
  not_dispatched: { label: "未下发", type: "default" },
  partial: { label: "各目标结果不同", type: "warning" },
} as const;

export type CallOutcome = keyof typeof outcomes;

export function callOutcome(value?: string) {
  if (!value || !Object.prototype.hasOwnProperty.call(outcomes, value)) return undefined;
  return outcomes[value as CallOutcome];
}
