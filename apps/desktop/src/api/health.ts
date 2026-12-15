import { invoke } from "@tauri-apps/api/core";

export const metrics = [
  { key: "load", title: "每核负载", unit: "%" },
  { key: "memory", title: "内存", unit: "%" },
  { key: "disk", title: "根盘", unit: "%" },
  { key: "inodes", title: "根盘 inode", unit: "%" },
  { key: "swap", title: "交换空间", unit: "%" },
  { key: "failed", title: "失败服务", unit: " 个" },
] as const;

export type Metric = (typeof metrics)[number];

export const healthLabels = {
  healthy: "正常", warning: "关注", critical: "严重", partial: "部分缺测", unknown: "未能确认",
};

export interface Sample {
  id: number;
  at: number;
  source: "manual" | "watch" | "mcp";
  level: keyof typeof healthLabels;
  metrics: Record<Metric["key"], number | null>;
  signals: {
    key: string;
    level: "warning" | "critical";
    title: string;
    evidence: string;
    next: string;
  }[];
  issue: string | null;
  change: "first" | "stable" | "new" | "worse" | "improved" | "recovered" | "unverified";
  requestId: string | null;
}

export interface HealthServer {
  id: string;
  name: string;
  group: string | null;
  allowAi: boolean;
  strict: boolean;
  watch: boolean;
  running: boolean;
  latest: Sample | null;
  history: Sample[];
}

export interface HealthOverview {
  enabled: boolean;
  modelReady: boolean;
  intervalMinutes: number;
  servers: HealthServer[];
}

export interface Diagnosis {
  summary: string;
  steps: string[];
  verification: string;
}

export const healthApi = {
  overview: () => invoke<HealthOverview>("health_overview"),
  check: (servers: string[]) => invoke<void>("health_check", { servers }),
  watch: (servers: string[], intervalMinutes: number) => invoke<void>("health_set_watch", { servers, intervalMinutes }),
  diagnose: (serverId: string, sampleId: number) => invoke<Diagnosis>("health_diagnose", { serverId, sampleId }),
};

export function eligible(row: HealthServer) {
  return row.allowAi && !row.strict;
}

export function measurement(sample: Sample, metric: Metric) {
  const value = sample.metrics[metric.key];
  return value == null ? "—" : value + metric.unit;
}

// 只拼接预定义字段、数字和 UUID。资产名、分组、地址、远端文本、模型建议都不进入外部任务。
export function investigation(row: HealthServer) {
  const sample = row.latest;
  if (!sample || !eligible(row) || !/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(row.id)) return "";
  const evidence = metrics
    .filter(m => Number.isFinite(sample.metrics[m.key]))
    .map(m => m.title + " " + measurement(sample, m)).join("，");
  const baseline = evidence && sample.level !== "unknown" && Number.isSafeInteger(sample.id) && sample.id > 0
    ? sample.id : undefined;
  const check = JSON.stringify({ mode: "check", servers: [row.id], baseline_id: baseline });
  return [
    "请用 ServerDesk MCP 对这台 Linux 主机做只读排查。",
    new Date(sample.at).toISOString() + " 的巡检记录为" + (evidence || "缺测") + "。每核负载按一分钟平均负载除以核数计算。",
    "先调用 inspect_health " + check + " 核对最新状态和变化，再按需收集只读证据。",
    "列明异常、可能原因、不确定项和验证步骤。不要执行变更，不要读取凭据。提出需要人工决定的最小操作。",
    baseline ? "处理后用以上参数和新的调用编号复查，保留 baseline_id 对比处置前的样本。缺测时不要判定已恢复。"
      : "先获取有效样本，处理后用同一工具复查。缺测时不要判定已恢复。",
  ].join("\n");
}
