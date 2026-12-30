// IPC 以请求 ID 关联活动的开始和结束，审批和审计走各自的事件流。
import { defineStore } from "pinia";
import { emitTo, listen } from "@tauri-apps/api/event";
import { callOutcome, type CallOutcome } from "../api/callOutcome";

export interface ActivityItem {
  id: string;
  ts: string;
  startedAt: number;
  total?: number | null;
  tool: string;
  server: string;
  /** 这条调用做了什么（脱敏后的命令/路径，点开记录时展示） */
  detail: string;
  running: boolean;
  ok: boolean | null;
  status?: CallOutcome;
  serverId?: string;
  manual?: boolean;
  cancelled?: boolean;
  bytes?: number;
}

export interface TaskStageEvent {
  requestId: string;
  stage: "gate" | "static_guard" | "ai_review" | "approval" | "execute" | "finish";
  status: "running" | "passed" | "warn" | "blocked" | "skipped" | "failed";
  title: string;
  summary: string;
  ts: string;
  meta?: Record<string, unknown>;
}

export function currentStageText(
  item: Pick<ActivityItem, "id" | "running">,
  stages: Record<string, TaskStageEvent[]>,
): string {
  if (!item.running) return "";
  const list = stages[item.id];
  if (!list?.length) return "";
  for (let i = list.length - 1; i >= 0; i--) {
    if (list[i].stage !== "finish" && list[i].title) return list[i].title;
  }
  return "";
}

export function activityLabel(item: ActivityItem) {
  if (item.cancelled) return "已取消";
  if (item.running) return "执行中";
  return callOutcome(item.status)?.label ?? (item.ok ? "已完成" : "未成功");
}

interface ActivityEvent {
  id: string;
  phase: "start" | "done";
  tool: string;
  server: string;
  /** 已脱敏的调用内容；done 事件也会带（与 start 相同） */
  detail?: string;
  ok?: boolean;
  status?: CallOutcome;
  serverId?: string;
  manual?: boolean;
  cancelled?: boolean;
  bytes?: number;
}

type DesktopTask = "ssh_connect" | "ssh_disconnect" | "ssh_test" | "ssh_exec" | "sftp_upload" | "sftp_download";
const toolLabels: Record<string, string> = {
  ssh_connect: "连接服务器", ssh_disconnect: "断开连接", ssh_test: "SSH 测试",
  ssh_exec: "手动命令", sftp_upload: "文件上传", sftp_download: "文件下载",
  exec_command: "单机命令", exec_batch: "批量命令", list_servers: "服务器列表",
  server_status: "服务器状态", list_files: "目录查询", read_file: "文件读取",
  inspect_health: "健康巡检",
  investigate: "分步排查", list_incidents: "读取事件", service_topology: "服务拓扑",
  plan_recovery: "修复预演", apply_recovery: "审批修复",
  write_file: "文件写入", append_file: "文件追加", upload_file: "文件上传",
  download_file: "文件下载", restore_file: "文件恢复", tail_log: "日志读取",
  log_search: "日志搜索", list_services: "服务查询", port_check: "端口检查",
  list_file_backups: "文件备份", get_call_status: "调用状态",
};
export function toolLabel(item: Pick<ActivityItem, "tool">) {
  return toolLabels[item.tool.replace(/^mcp_/, "")] ?? item.tool;
}

export function sizeLabel(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1048576) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1048576).toFixed(1)} MB`;
}

/** 主窗口同步记录，跨窗口只发送服务器标识、名称、状态和计数。 */
export function startDesktopTask({ id: serverId, name: server }: { id: string; name: string }, tool: DesktopTask) {
  const store = useActivityStore();
  const task = { id: "desktop-" + crypto.randomUUID(), tool, serverId, server, manual: true };
  const send = (payload: ActivityEvent) => emitTo("activity-float", "tool-activity", payload).catch(() => {});
  const start: ActivityEvent = { ...task, phase: "start" };
  store.accept(start);
  const started = send(start);
  const finish = (outcome: CallOutcome | "cancelled", bytes?: number) => {
    const done: ActivityEvent = {
      ...task, phase: "done", bytes, ok: outcome === "success",
      cancelled: outcome === "cancelled", status: outcome === "cancelled" ? undefined : outcome,
    };
    store.accept(done);
    void started.then(() => send(done));
  };
  return Object.assign(finish, { id: task.id });
}

interface Progress { transferId: string; bytes: number; total: number | null }

const MAX_ENTRIES = 50;
const MAX_STAGES_PER_TASK = 40;
let subscribed = false;

export const useActivityStore = defineStore("activity", {
  state: () => ({
    entries: [] as ActivityItem[],
    stages: {} as Record<string, TaskStageEvent[]>,
  }),
  getters: {
    runningCount: (s) => s.entries.filter((e) => e.running).length,
  },
  actions: {
    async init(isVisible: () => boolean = () => true) {
      if (subscribed) return;
      subscribed = true;
      try {
        await listen<ActivityEvent>("tool-activity", ({ payload }) => {
          if (isVisible()) this.accept(payload);
        });
      } catch (error) {
        subscribed = false;
        throw error;
      }
      await listen<TaskStageEvent>("task-stage", ({ payload }) => {
        if (isVisible()) this.acceptStage(payload);
      });
      await listen<Progress>("sftp-progress", ({ payload }) => {
        if (!isVisible()) return;
        const entry = this.entries.find(item => item.id === payload.transferId && item.running);
        if (!entry || !entry.manual) return;
        entry.bytes = payload.bytes;
        entry.total = payload.total;
      });
    },
    acceptStage(event: TaskStageEvent) {
      if (!event?.requestId) return;
      const list = this.stages[event.requestId] ?? [];
      list.push(event);
      if (list.length > MAX_STAGES_PER_TASK) list.splice(0, list.length - MAX_STAGES_PER_TASK);
      this.stages[event.requestId] = [...list];
    },
    accept(payload: ActivityEvent) {
      const index = this.entries.findIndex(entry => entry.id === payload.id);
      const previous = this.entries[index];
      // 只允许在本次解锁中真正开始过的任务结束。重复及跨锁定回执留在审计中。
      if (payload.phase === "start" ? !!previous : !previous?.running) return;
      if (previous) this.entries.splice(index, 1);
      const now = Date.now();
      this.entries.unshift({
        id: payload.id, ts: new Date(now).toISOString(), startedAt: previous?.startedAt ?? now,
        tool: payload.tool, server: payload.server, serverId: payload.serverId,
        detail: payload.detail ?? previous?.detail ?? "",
        running: payload.phase === "start",
        ok: payload.phase === "start" || payload.cancelled ? null : payload.ok === true,
        manual: payload.manual, cancelled: payload.cancelled,
        bytes: payload.bytes ?? previous?.bytes, total: previous?.total, status: payload.status,
      });
      if (this.entries.length > MAX_ENTRIES) {
        let finished = 0;
        this.entries = this.entries.filter(entry => entry.running || ++finished <= MAX_ENTRIES);
        const keep = new Set(this.entries.map(e => e.id));
        for (const id of Object.keys(this.stages)) {
          if (!keep.has(id)) delete this.stages[id];
        }
      }
    },
    clear() {
      this.entries = [];
      this.stages = {};
    },
  },
});
