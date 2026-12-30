<script setup lang="ts">
import { h, onMounted, onUnmounted, shallowRef, watch } from "vue";
import { NButton, useNotification } from "naive-ui";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, type PendingApproval } from "../api";
import ApprovalReason from "./ApprovalReason.vue";
import ApprovalReviewNote from "./ApprovalReviewNote.vue";
import { loadAlertChime } from "../alert";
import { notifyPermission } from "../notifyStatus";

// 前端只维护审批卡片和菜单角标。原生端统一发送系统通知、播放提示音和定时提醒。
const props = defineProps<{ currentPage?: string; unlocked: boolean }>();
const emit = defineEmits<{ (e: "snapshot", list: PendingApproval[] | null): void; (e: "open"): void }>();

const notification = useNotification();
const alerts = new Map<string, ReturnType<typeof notification.warning>>();
watch(() => [props.currentPage, props.unlocked] as const, ([page, unlocked]) => {
  if (unlocked && page === "servers") clearAlerts();
});

const POLL_MS = 10000;

let pollTimer: number | undefined;
const listeners: UnlistenFn[] = [];
let disposed = false;
let refreshVersion = 0;
const pending = shallowRef(new Map<string, PendingApproval>());
let lastIds = new Set<string>();

watch(() => props.unlocked, ready => {
  if (ready) return;
  // 失效的查询不能在锁定后写回正文。重新解锁时只展示新快照。
  ++refreshVersion;
  pending.value = new Map();
});

function clearAlerts() {
  for (const alert of alerts.values()) alert.destroy();
  alerts.clear();
}

async function checkPerm() {
  await notifyPermission();
}

async function refresh() {
  const version = ++refreshVersion;
  try {
    const list = await api.approvalsPending();
    if (disposed || version !== refreshVersion) return;
    // 保险库锁定事件可能晚于受限快照返回。仅有截止时间的记录不能用于主窗口审批。
    if (props.unlocked && list.some(item => !item.command?.trim())) throw new Error("审批预览暂不可用");
    const ids = new Set(list.map(item => item.id));
    pending.value = props.unlocked ? new Map(list.map(item => [item.id, item])) : new Map();
    emit("snapshot", list);
    for (const [id, alert] of alerts) {
      if (!ids.has(id)) {
        alert.destroy();
        alerts.delete(id);
      }
    }
    for (const { id } of list) if (!lastIds.has(id)) alertOnce(id);
    lastIds = ids;
  } catch {
    if (disposed || version !== refreshVersion) return;
    // 只保留去重用的编号。刷新恢复后不为同一批请求重复弹卡。
    pending.value = new Map();
    clearAlerts();
    emit("snapshot", null);
  }
}

defineExpose({ refresh });

function summarize(item: PendingApproval): string {
  const command = item.command.replace(/\s+/g, " ").trim();
  return command.length > 110 ? `${command.slice(0, 110)}…` : command;
}

function alertOnce(id: string) {
  // 在服务器页时审批窗口直接从 AI 核心中枢光球冒出，不再弹右上角通知重复遮挡。
  if (props.unlocked && props.currentPage === "servers") return;
  const alert = notification.warning({
    title: "AI 操作待审批",
    duration: 10000,
    keepAliveOnHover: true,
    onAfterLeave: () => { if (alerts.get(id) === alert) alerts.delete(id); },
    content: () => {
      if (!props.unlocked) return "解锁保险库后可查看待审批操作。";
      const item = pending.value.get(id);
      if (!item) return null;
      return h("div", { style: "display:flex;flex-direction:column;gap:8px" }, [
        item.approvalReason ? h(ApprovalReason, { reason: item.approvalReason }) : null,
        h(
          "div",
          { style: "font-size:13px;line-height:1.6;word-break:break-all" },
          `「${item.serverName}」请求执行：${summarize(item)}`
        ),
        item.aiNote ? h(ApprovalReviewNote, { note: item.aiNote, approvalReason: item.approvalReason }) : null,
        h(
          "div",
          { style: "font-size:12px;opacity:.6" },
          "到期后自动拒绝"
        ),
        h(
          NButton,
          {
            size: "tiny",
            type: "primary",
            onClick: () => emit("open"),
          },
          { default: () => "查看审批" }
        ),
      ]);
    },
  });
  alerts.set(id, alert);
}

onMounted(() => {
  void loadAlertChime();
  window.addEventListener("focus", checkPerm);
  void checkPerm();

  void refresh();
  // 到达事件与轮询共用队列快照，按审批 ID 只提醒一次。
  void Promise.allSettled([
    listen("approvals-updated", refresh),
  ]).then((results) => {
    for (const result of results) {
      if (result.status !== "fulfilled") continue;
      if (disposed) result.value();
      else listeners.push(result.value);
    }
    if (!disposed) void refresh();
  });
  pollTimer = window.setInterval(refresh, POLL_MS);
});

onUnmounted(() => {
  window.removeEventListener("focus", checkPerm);
  if (pollTimer) window.clearInterval(pollTimer);
  disposed = true;
  listeners.forEach(stop => stop());
});
</script>

<template>
  <span style="display: none" />
</template>
