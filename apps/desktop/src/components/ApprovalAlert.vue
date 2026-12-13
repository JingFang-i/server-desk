<script setup lang="ts">
import { h, onMounted, onUnmounted, shallowRef, watch } from "vue";
import { NButton, useNotification } from "naive-ui";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, type ApprovalReview, type PendingApproval } from "../api";
import ApprovalReviewNote from "./ApprovalReviewNote.vue";
import { loadAlertChime } from "../alert";
import { notifyPermission } from "../notifyStatus";

// 前端只维护审批卡片和菜单角标。原生端统一发送系统通知、播放提示音和定时提醒。
const props = defineProps<{ currentPage?: string; unlocked: boolean }>();
const emit = defineEmits<{ (e: "snapshot", list: PendingApproval[] | null): void; (e: "open"): void }>();

const notification = useNotification();
watch(() => props.currentPage, (page) => {
  if (page === "approvals") notification.destroyAll();
});

const POLL_MS = 10000;

let pollTimer: number | undefined;
const listeners: UnlistenFn[] = [];
let disposed = false;
let refreshVersion = 0;
const pending = shallowRef(new Map<string, PendingApproval>());

async function checkPerm() {
  await notifyPermission();
}

async function refresh() {
  const version = ++refreshVersion;
  try {
    const list = await api.approvalsPending();
    if (disposed || version !== refreshVersion) return;
    const previous = pending.value;
    pending.value = new Map(list.map((item) => [item.id, item]));
    emit("snapshot", list);
    for (const item of list) {
      if (!previous.has(item.id)) alertOnce(item);
    }
  } catch {
    if (!disposed && version === refreshVersion) emit("snapshot", null);
  }
}

defineExpose({ refresh });

function summarize(item: PendingApproval): string {
  const command = item.command.replace(/\s+/g, " ").trim();
  return command.length > 110 ? `${command.slice(0, 110)}…` : command;
}

function alertOnce(item: PendingApproval) {
  // 在审批中心时不再弹卡片遮挡列表。
  if (props.currentPage === "approvals") return;
  const renderNote = (note: ApprovalReview | null) => note
    ? h(ApprovalReviewNote, { note })
    : null;
  notification.warning({
    title: "AI 操作待审批",
    duration: 10000,
    keepAliveOnHover: true,
    content: () => props.unlocked ?
      h("div", { style: "display:flex;flex-direction:column;gap:8px" }, [
        h(
          "div",
          { style: "font-size:13px;line-height:1.6;word-break:break-all" },
          `「${item.serverName}」请求执行：${summarize(item)}`
        ),
        renderNote(pending.value.get(item.id)?.aiNote ?? item.aiNote),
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
          { default: () => "去审批中心" }
        ),
      ]) : "解锁保险库后可查看待审批操作。",
  });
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
