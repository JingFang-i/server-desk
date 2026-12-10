// IPC 以请求 ID 关联活动的开始和结束，审批和审计走各自的事件流。
import { defineStore } from "pinia";
import { listen } from "@tauri-apps/api/event";
import { callOutcome, type CallOutcome } from "../api/callOutcome";

export interface ActivityItem {
  id: string;
  ts: string;
  tool: string;
  server: string;
  /** 这条调用做了什么（脱敏后的命令/路径，点开记录时展示） */
  detail: string;
  running: boolean;
  ok: boolean | null;
  status?: CallOutcome;
}

export function activityLabel(item: ActivityItem) {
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
}

const MAX_ENTRIES = 50;
let subscribed = false;

export const useActivityStore = defineStore("activity", {
  state: () => ({
    entries: [] as ActivityItem[],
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
          if (!isVisible()) return;
          const { id, phase, tool, server, detail, ok, status } = payload;
          const ts = new Date().toISOString();
          const index = this.entries.findIndex(entry => entry.id === id);
          if (index >= 0 && phase === "start") return;
          const previous = index >= 0 ? this.entries.splice(index, 1)[0] : undefined;
          this.entries.unshift({
            id, ts, tool, server,
            detail: detail ?? previous?.detail ?? "",
            running: phase === "start",
            ok: phase === "start" ? null : ok === true,
            status,
          });
          // 保留全部在途调用，历史容量只限制已结束的记录。
          if (this.entries.length > MAX_ENTRIES) {
            let finished = 0;
            this.entries = this.entries.filter(entry => {
              if (entry.running) return true;
              finished++;
              return finished <= MAX_ENTRIES;
            });
          }
        });
      } catch (error) {
        subscribed = false;
        throw error;
      }
    },
    clear() {
      this.entries = [];
    },
  },
});
