<script setup lang="ts">
import { h, onMounted, onUnmounted, shallowRef, watch } from "vue";
import { NButton, useNotification } from "naive-ui";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, type ApprovalReview, type PendingApproval } from "../api";
import ApprovalReviewNote from "./ApprovalReviewNote.vue";
import { armAlertSound, playApprovalChime } from "../alert";
import { notifyPermission } from "../notifyStatus";

/**
 * 全局审批提醒：新审批到达 → 提示音 + 应用内通知 + 菜单角标；
 * 待审批未处理期间每 30 秒再响一次（审批 120 秒后自动拒绝，避免静默过期）。
 * 系统级通知与程序坞/任务栏提示由 Rust 侧（notify.rs）发送，两者互为补充。
 * 顶部横幅（R8 后置增强）：提示音未启用 / 系统通知未授权时显式提示，一键修复——
 * 「提示音一定会响」的两个前提（音频上下文已解锁、系统通知已授权）不再靠运气。
 */
const props = defineProps<{ /** 当前页面：已在审批中心时不再弹卡，只保留声音提醒 */ currentPage?: string; unlocked: boolean }>();
const emit = defineEmits<{ (e: "snapshot", list: PendingApproval[] | null): void; (e: "open"): void }>();

const notification = useNotification();
watch(() => props.currentPage, (page) => {
  if (page === "approvals") notification.destroyAll();
});

const POLL_MS = 10000;
const REMIND_MS = 30000;

let pollTimer: number | undefined;
let remindTimer: number | undefined;
const listeners: UnlistenFn[] = [];
let disposed = false;
let refreshVersion = 0;
const pending = shallowRef(new Map<string, PendingApproval>());
let pendingCount = 0;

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
    pendingCount = list.length;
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
  // 到达时播放当前提示音，未处理每 30 秒重复；已在审批中心时人正盯着列表，
  // 不再弹应用内通知卡遮挡视线（系统通知不受影响，后台场景仍有）。
  playApprovalChime(true);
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
  // 音频上下文持续尝试解锁，直到真的能出声（一次失败不再永久静音）
  armAlertSound();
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
  remindTimer = window.setInterval(() => {
    if (pendingCount > 0) playApprovalChime(true);
  }, REMIND_MS);
});

onUnmounted(() => {
  window.removeEventListener("focus", checkPerm);
  if (pollTimer) window.clearInterval(pollTimer);
  if (remindTimer) window.clearInterval(remindTimer);
  disposed = true;
  listeners.forEach(stop => stop());
});
</script>

<template>
  <span style="display: none" />
</template>
