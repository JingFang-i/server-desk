import { invoke } from "@tauri-apps/api/core";
import type { Sample } from "./health";

export const directions = {
  general: "综合排查", full: "四项深查", cpu: "负载与 I/O", memory: "内存与换页", storage: "磁盘与节点",
  services: "服务可用性", verify: "处置后复核",
};
export type Focus = keyof typeof directions;
export type DeskTab = "investigate" | "incidents" | "topology" | "receipts";
export const symptomLabels = {
  load: "每核负载", memory: "内存压力", disk: "根分区空间", inodes: "文件节点",
  failed: "系统服务失败", swap: "交换空间", connection: "采集不可用", service: "应用服务异常",
};
export type Symptom = keyof typeof symptomLabels;
export const causes = {
  resource: "资源不足", traffic: "流量变化", deployment: "部署变更", dependency: "上游依赖",
  configuration: "配置问题", process: "进程异常", connectivity: "连接问题", unknown: "暂未确定",
};
export const treatments = {
  capacity: "增加容量", reducedLoad: "减少负载", startService: "启动服务", restoredConfig: "恢复配置",
  fixedDependency: "修复依赖", revertedRelease: "回退发布", reconnected: "恢复连接", selfRecovered: "自行恢复", other: "其他处置",
};
export const transitions = {
  detected: "首次发现", escalated: "严重度升级", eased: "严重度下降", missing: "采集缺失，等待复核",
  observed: "重新取得异常证据", acknowledged: "已知悉", recovered: "已验证恢复", rechecked: "补采确认可用", reviewed: "人工复盘",
};
export interface Lesson { cause: keyof typeof causes; treatment: keyof typeof treatments }
export interface Host {
  id: string; name: string; group: string | null; revision: string; watch: boolean;
  level: Sample["level"] | null; lastAt: number | null;
}
export interface Incident {
  id: string; serverId: string; serviceId: string | null; symptom: Symptom; severity: "warning" | "critical";
  startedAt: number; lastAt: number; acknowledgedAt: number | null; resolvedAt: number | null;
  unverified: boolean; observations: number; value: number | null; peak: number | null;
  sampleId: number | null; lesson: Lesson | null;
  events: { at: number; kind: keyof typeof transitions; value: number | null; requestId: string | null }[];
  memory: { previous: number; reviewed: number; lastLesson: Lesson | null; lastResolvedAt: number | null };
}
export interface Cluster { symptom: Symptom; startedAt: number; servers: string[]; incidentIds: string[] }
export interface Forecast {
  serverId: string; symptom: "disk" | "inodes"; observedAt: number; spanMinutes: number;
  points: number; current: number; gain: number; minutesToCritical: number;
}
export const supportLabels = { observed: "直接观测", correlated: "关联线索", unconfirmed: "待验证" };
export interface Finding {
  kind: string; title: string; support: keyof typeof supportLabels; evidence: string; verify: string;
}
export const availability = {
  available: "可用", stopped: "已停止", failed: "失败", portDown: "端口未监听", unknown: "待核实",
};
export const units = { active: "运行", inactive: "已停止", failed: "失败", starting: "启动中", stopping: "停止中", missing: "未找到", unknown: "未知" };
export interface Check {
  at: number; state: keyof typeof availability; unit: keyof typeof units | null;
  listening: boolean | null; restarts: number | null;
}
export interface Definition {
  serverId: string; application: string; label: string; unit: string;
  port: number | null; allowRecovery: boolean; requires: string[];
}
export interface Service { id: string; revision: string; config: Definition; latest: Check | null }
export interface Relation { serviceId: string; upstreamAlerts: string[]; affected: string[]; uncertain: boolean; unavailableDependencies: boolean }
export const probeLabels = {
  cpu: "计算排队", io: "读写阻塞", memory: "内存构成", paging: "换页活动", storage: "根分区余量", services: "服务重试",
};
export interface Evidence {
  probe: keyof typeof probeLabels; at: number; reason: string; numbers: Record<string, number>;
  finding: string; noteworthy: boolean;
}
export const planners = {
  local: "本机规则", model: "AI 研判", fallback: "模型未返回有效方向，已使用本机规则",
  quota: "本小时研判额度已用完，按本机规则排查", providerChanged: "模型设置已变更，需重新授权", noData: "缺少有效样本",
};
export interface Report {
  requestId: string; serverId: string; at: number; source: Sample["source"]; focus: Focus;
  sampleId: number; metrics: Sample["metrics"]; previous: Sample["metrics"] | null; previousAt: number | null;
  change: Sample["change"]; issue: string | null; planner: keyof typeof planners; hypothesis: string | null; verification: string | null;
  findings?: Finding[]; synthesis?: keyof typeof planners | null;
  evidence: Evidence[]; services: { id: string; check: Check; upstreamAlerts: number; affected: number; uncertain: boolean }[];
  response: { symptom: Symptom; incidentId: string; serviceId: string | null; situation: string; next: string; verify: string; fallback: string }[];
  summary: string; partial: boolean;
}
export interface Batch { status: "success" | "partial" | "failed"; reports: Report[]; skipped: string[] }
export const phases = {
  awaitingApproval: "等待审批", rejected: "已拒绝", expired: "审批未完成", cancelled: "条件变化，未执行",
  starting: "正在启动", verifying: "验证实例与端口", recovered: "已验证恢复", rollingBack: "正在回退",
  rolledBack: "已回退至停止状态", manualCheck: "状态不明，需人工核查",
};
export type Phase = keyof typeof phases;
export interface Receipt {
  id: string; requestId: string; serverId: string; serviceId: string; at: number; phase: Phase;
  timeline: { at: number; phase: Phase; check: Check | null }[];
}
export interface Preview {
  serverId: string; serviceId: string; planId: string | null; expiresAt: number | null; before: Check;
  blockers: string[]; steps: string[]; affected: number; impact: string;
}
export interface DeskHistory { cases: Incident[]; reports: Report[]; receipts: Receipt[] }
export interface Desk extends DeskHistory {
  enabled: boolean; modelReady: boolean; excluded: number; hosts: Host[]; version: number;
  services: Service[]; relations: Relation[]; clusters: Cluster[]; forecasts?: Forecast[];
  active: { id: string; kind: "investigate" | "watch" | "preview" | "repair"; startedAt: number; servers: string[]; stage: string; cancellable: boolean }[];
  watchTicket: string | null; intervalMinutes: number; duty: boolean; dutyModel: boolean; providerChanged: boolean;
}

export const deskApi = {
  overview: () => invoke<Desk>("workbench_overview"),
  history: (serverId: string) => invoke<DeskHistory>("workbench_history", { serverId }),
  run: (servers: string[], focus: Focus, useModel: boolean) => invoke<Batch>("workbench_run", { servers, focus, useModel }),
  cancel: (jobId: string) => invoke<void>("workbench_cancel", { jobId }),
  annotate: (event: Incident, lesson: Lesson | null) => invoke<void>("workbench_annotate", { serverId: event.serverId, incidentId: event.id, lesson }),
  save: (config: Definition, serviceId: string | null, version: number, revision: string, dropUnavailable: boolean) =>
    invoke<string>("workbench_save_service", { config, serviceId, version, revision, dropUnavailable }),
  remove: (item: Service, version: number) => invoke<void>("workbench_remove_service", { serverId: item.config.serverId, serviceId: item.id, version }),
  duty: (ticket: string | null, useModel: boolean) => invoke<void>("workbench_duty", { ticket, useModel }),
  preview: (item: Service) => invoke<Preview>("workbench_preview", { serverId: item.config.serverId, serviceId: item.id }),
  apply: ({ serverId, serviceId, planId }: Preview) => invoke<Receipt>("workbench_apply", { serverId, serviceId, planId }),
};
