<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import { NAlert, NButton, NEmpty, NIcon, NSpin, NTag, useMessage } from "naive-ui";
import {
  CheckmarkCircleOutline, CloseOutline, RefreshOutline, ServerOutline, SparklesOutline, TimerOutline,
} from "@vicons/ionicons5";

import { api, type PendingApproval } from "../api";
import { useApprovalPause } from "../composables/useApprovalPause";
import { useServersStore } from "../stores/servers";
import { useSpatialStore } from "../stores/spatial";
import ApprovalReason from "./ApprovalReason.vue";
import ApprovalReviewNote from "./ApprovalReviewNote.vue";
import CommandGrants from "./CommandGrants.vue";

const props = defineProps<{
  snapshot?: PendingApproval[] | null;
  focusRequest?: { id: string } | null;
}>();
const emit = defineEmits<{
  updated: [];
  openAudit: [];
  task: [id: string];
  close: [];
}>();

const servers = useServersStore();
const spatial = useSpatialStore();
const message = useMessage();

const lastTask = ref("");
const items = ref<PendingApproval[]>([]);
const loading = ref(true);
const loadError = ref(false);
const now = ref(Date.now());
const deciding = reactive(new Map<string, boolean>());
const { paused, pause } = useApprovalPause();
const confirming = ref<Pick<PendingApproval, "id" | "revision"> | null>(null);
const errors = reactive(new Map<string, string>());
const handled = new Set<string>();
const portalRef = ref<HTMLElement>();
const targetId = ref("");
const missingTarget = ref(false);
let located: { id: string } | null = null;
let timer: number | undefined;

const vw = ref(typeof window === "undefined" ? 1280 : window.innerWidth);
const vh = ref(typeof window === "undefined" ? 800 : window.innerHeight);

function onResize() {
  vw.value = window.innerWidth;
  vh.value = window.innerHeight;
}

function secondsLeft(expiresAt: string) {
  return Math.max(0, Math.ceil((Date.parse(expiresAt) - now.value) / 1000));
}

function isConfirming(item: PendingApproval) {
  return confirming.value?.id === item.id && confirming.value.revision === item.revision
    && !!item.rememberCount && !item.preview?.truncated && secondsLeft(item.expiresAt) > 0;
}

function offerGrant(item: PendingApproval) {
  if (paused.value || deciding.has(item.id)) return;
  confirming.value = { id: item.id, revision: item.revision };
  pause();
}

const sorted = computed(() => [...items.value].sort(
  (a, b) => Date.parse(a.expiresAt) - Date.parse(b.expiresAt),
));

const isAlertTone = computed(() => loadError.value || items.value.length > 0);

// 根据 AI 核心中枢屏幕坐标计算浮窗位置与能量涌出锚点，保证在 900×600 与 1440×900 下都不裁切溢出
const portalLayout = computed(() => {
  const w = vw.value;
  const h = vh.value;
  const hasRightInspector = spatial.inspectorOpen && w >= 1160;
  const sidebarLeft = w >= 960 ? 228 : 80;
  const rightBound = hasRightInspector ? w - 388 : w - 18;
  const maxWidth = Math.max(300, rightBound - sidebarLeft - 24);
  const portalW = Math.min(hasRightInspector ? 500 : 560, maxWidth, w - 36);
  const minTop = 66;
  const maxBottom = h - 58;
  const maxH = Math.max(240, Math.min(h * 0.68, maxBottom - minTop));

  const anchor = spatial.nexusAnchor;
  if (!anchor.visible) {
    const left = Math.max(16, Math.min(w - portalW - 16, (w - portalW) / 2));
    const bottom = 92;
    return {
      docked: true,
      left,
      bottom,
      width: portalW,
      maxHeight: Math.max(240, Math.min(h - bottom - minTop, h * 0.66)),
      originX: portalW / 2,
      originY: 420,
      beam: null as null | { x1: number; y1: number; x2: number; y2: number; halfSpread: number; ax: number; ay: number },
    };
  }

  const desiredCenterX = anchor.x;
  const minLeft = Math.min(sidebarLeft + 12, Math.max(12, w - portalW - 12));
  const maxLeft = Math.max(minLeft, rightBound - portalW - 12);
  const left = Math.max(minLeft, Math.min(maxLeft, desiredCenterX - portalW / 2));

  // 浮窗优先悬浮于光球正上方并留出完整球体与能量光锥空间，同时确保不压住 header 或越出底栏
  const preferredBottom = h - (anchor.y - 92);
  const minBottom = 58;
  const maxBottomOffset = Math.max(minBottom, h - (minTop + 260));
  const bottom = Math.max(minBottom, Math.min(maxBottomOffset, preferredBottom));
  const portalBottomY = h - bottom;
  const availH = Math.max(220, Math.min(maxH, portalBottomY - minTop));

  const originX = Math.max(32, Math.min(portalW - 32, anchor.x - left));
  const originY = Math.max(80, anchor.y - (portalBottomY - availH));

  const showBeam = anchor.y > portalBottomY + 12 && anchor.y < h - 10;
  const beam = showBeam ? {
    x1: anchor.x,
    y1: anchor.y - 44,
    x2: left + portalW / 2,
    y2: portalBottomY,
    halfSpread: Math.min(96, portalW * 0.18),
    ax: anchor.x,
    ay: anchor.y,
  } : null;

  return {
    docked: false,
    left,
    bottom,
    width: portalW,
    maxHeight: availH,
    originX,
    originY,
    beam,
  };
});

const portalStyle = computed(() => ({
  left: `${Math.round(portalLayout.value.left)}px`,
  bottom: `${Math.round(portalLayout.value.bottom)}px`,
  width: `${Math.round(portalLayout.value.width)}px`,
  maxHeight: `${Math.round(portalLayout.value.maxHeight)}px`,
  transformOrigin: `${Math.round(portalLayout.value.originX)}px ${Math.round(portalLayout.value.originY)}px`,
}));

// 全局提醒负责订阅与兜底轮询，审批浮窗只消费同一份快照。
watch([() => props.snapshot, () => props.focusRequest], async ([next, request]) => {
  if (confirming.value && !next?.some(isConfirming)) confirming.value = null;
  if (!request || request !== located) {
    targetId.value = "";
    missingTarget.value = false;
  }
  if (!next) {
    // 队列失效时撤掉旧的命令、审批原因和操作按钮，恢复后再按原请求编号定位。
    items.value = [];
    located = null;
    targetId.value = "";
    missingTarget.value = false;
    loading.value = next === undefined;
    loadError.value = next === null;
    return;
  }
  loading.value = false;
  loadError.value = false;
  const pendingIds = new Set(next.map(({ id }) => id));
  for (const id of handled) if (!pendingIds.has(id)) handled.delete(id);
  items.value = next.filter(({ id }) => !handled.has(id));
  for (const id of errors.keys()) if (!pendingIds.has(id)) errors.delete(id);
  if (request && request !== located) {
    located = request;
    now.value = Date.now();
    const match = items.value.find(item => item.id === request.id && secondsLeft(item.expiresAt) > 0);
    targetId.value = match?.id ?? "";
    missingTarget.value = !match;
    await nextTick();
    if (request !== props.focusRequest) return;
    // 定位到整张请求卡，避免聚焦批准按钮后按回车误提交。
    const target = portalRef.value?.querySelector<HTMLElement>(".approval-item.is-target, .missing-target");
    target?.focus({ preventScroll: true });
    target?.scrollIntoView({ block: "center" });
    if (match?.serverName) {
      spatial.highlightedServerId = servers.servers.find((s) => s.name === match.serverName)?.id ?? null;
    }
  }
}, { immediate: true });

function refresh() {
  loading.value = true;
  emit("updated");
}

async function decide(item: PendingApproval, approved: boolean, always = false) {
  if (paused.value || deciding.has(item.id) || Date.parse(item.expiresAt) <= Date.now()) return;
  if (always && (!approved || !isConfirming(item))) return;
  pause();
  deciding.set(item.id, approved);
  errors.delete(item.id);
  try {
    await api.approvalDecide(item.id, approved, item.revision, always);
    lastTask.value = item.requestId ?? "";
    handled.add(item.id);
    items.value = items.value.filter(({ id }) => id !== item.id);
    message.success(always ? "已批准执行，可在「长期授权」中撤销" : approved ? "已批准执行，可在审计日志查看结果" : "已拒绝");
  } catch (e) {
    if (String(e).includes("审批不存在或已过期") || Date.parse(item.expiresAt) <= Date.now()) {
      handled.add(item.id);
      items.value = items.value.filter(({ id }) => id !== item.id);
      message.warning("该请求已过期或已被处理，请查看审计日志");
    } else if (always) {
      message.error("未能确认长期授权，请重新核对审批和授权列表");
    } else if (items.value.some(({ id }) => id === item.id)) {
      errors.set(item.id, String(e).includes("审批内容已更新")
        ? "审批内容已更新，请重新核对" : "未能提交审批决定，请重试");
    } else {
      message.warning("该请求已过期或已被处理，请查看审计日志");
    }
  } finally {
    if (confirming.value?.id === item.id) confirming.value = null;
    deciding.delete(item.id);
    emit("updated");
  }
}

function onKeydown(e: KeyboardEvent) {
  if (e.key !== "Escape") return;
  // 若上层已打开模态框（如长期授权），不要连带关掉审批浮窗
  if (document.querySelector('[role="dialog"], [aria-modal="true"]')) return;
  emit("close");
}

onMounted(() => {
  // 已有快照时保持列表可见、仅在后台静默校准，避免刚冒出浮窗时闪现「正在读取审批…」占位。
  if (props.snapshot === undefined) loading.value = true;
  emit("updated");
  timer = window.setInterval(() => {
    if (items.value.length > 0) now.value = Date.now();
  }, 1000);
  window.addEventListener("resize", onResize);
  window.addEventListener("keydown", onKeydown);
});

onUnmounted(() => {
  window.clearInterval(timer);
  window.removeEventListener("resize", onResize);
  window.removeEventListener("keydown", onKeydown);
  spatial.highlightedServerId = null;
});
</script>

<template>
  <div class="nexus-portal-layer">
    <!-- 从「AI 核心中枢」光球向上投射的发光能量锥 -->
    <svg
      v-if="portalLayout.beam"
      class="nexus-beam-svg"
      :class="{ 'is-amber': isAlertTone }"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id="nexus-beam-grad" x1="0" y1="1" x2="0" y2="0">
          <stop offset="0%" :stop-color="isAlertTone ? 'rgba(255,190,92,0.58)' : 'rgba(92,225,255,0.48)'" />
          <stop offset="65%" :stop-color="isAlertTone ? 'rgba(255,190,92,0.2)' : 'rgba(92,225,255,0.16)'" />
          <stop offset="100%" :stop-color="isAlertTone ? 'rgba(255,190,92,0.04)' : 'rgba(92,225,255,0.04)'" />
        </linearGradient>
      </defs>
      <polygon
        :points="`${portalLayout.beam.x1 - 14},${portalLayout.beam.y1} ${portalLayout.beam.x1 + 14},${portalLayout.beam.y1} ${portalLayout.beam.x2 + portalLayout.beam.halfSpread},${portalLayout.beam.y2} ${portalLayout.beam.x2 - portalLayout.beam.halfSpread},${portalLayout.beam.y2}`"
        fill="url(#nexus-beam-grad)"
      />
      <line
        :x1="portalLayout.beam.x1"
        :y1="portalLayout.beam.y1"
        :x2="portalLayout.beam.x2"
        :y2="portalLayout.beam.y2"
        :stroke="isAlertTone ? 'rgba(255,212,134,0.68)' : 'rgba(136,232,255,0.58)'"
        stroke-width="1.25"
        stroke-dasharray="4 4"
      />
      <circle
        :cx="portalLayout.beam.ax"
        :cy="portalLayout.beam.ay"
        r="14"
        fill="none"
        :stroke="isAlertTone ? 'rgba(255,190,92,0.7)' : 'rgba(92,225,255,0.62)'"
        stroke-width="1.5"
        class="beam-ring"
      />
    </svg>

    <Transition name="nexus-emerge" appear>
      <section
        ref="portalRef"
        class="approvals-page nexus-approval-portal"
        :class="{ 'is-amber': isAlertTone }"
        :style="portalStyle"
        role="region"
        aria-label="AI 核心中枢操作审批"
      >
        <header class="portal-header">
          <div class="portal-title">
            <span class="portal-orb" aria-hidden="true">
              <n-icon :component="SparklesOutline" size="14" />
            </span>
            <h2>AI 核心中枢 · 操作审批</h2>
            <span class="approval-total">{{ loadError ? "—" : items.length }}</span>
          </div>
          <div class="portal-tools">
            <CommandGrants />
            <n-button size="small" :loading="loading" @click="refresh">
              <template #icon><n-icon :component="RefreshOutline" /></template>
              刷新
            </n-button>
            <button
              type="button"
              class="portal-close"
              aria-label="收起审批窗口"
              title="收起 (Esc)"
              @click="emit('close')"
            >
              <n-icon :component="CloseOutline" size="16" />
            </button>
          </div>
        </header>

        <div class="portal-body">
          <n-button v-if="lastTask" size="small" secondary style="align-self:flex-start" @click="emit('task', lastTask)">
            查看刚处理的任务
          </n-button>
          <n-alert v-if="loadError" type="error" title="暂时无法刷新审批">
            已隐藏旧请求。请刷新后再处理审批。
          </n-alert>
          <n-alert v-if="missingTarget" type="warning" class="missing-target" tabindex="-1">
            从鹈鹕查看的请求已过期或已处理，请在审计日志中核对结果。
          </n-alert>

          <div v-if="!items.length && (loading || !loadError)" class="approval-empty">
            <n-spin v-if="loading" description="正在读取审批…" />
            <n-empty v-else description="暂无待审批请求">
              <template #icon><n-icon :component="CheckmarkCircleOutline" color="var(--success)" /></template>
              <template #extra><n-button size="small" secondary @click="emit('openAudit')">查看审计日志</n-button></template>
            </n-empty>
          </div>

          <article
            v-for="it in sorted"
            :key="it.id"
            class="approval-item"
            :class="{ 'is-target': it.id === targetId }"
            :tabindex="it.id === targetId ? -1 : undefined"
          >
            <div class="approval-head">
              <div class="approval-target">
                <n-icon :component="ServerOutline" color="var(--accent)" size="17" />
                <span>{{ it.serverName }}</span>
                <n-tag size="small" type="warning" :bordered="false">AI 请求</n-tag>
              </div>
              <span class="approval-clock" :class="{ urgent: secondsLeft(it.expiresAt) <= 20 }">
                <n-icon :component="TimerOutline" size="15" />
                {{ secondsLeft(it.expiresAt) ? `剩余 ${secondsLeft(it.expiresAt)} 秒` : "已过期" }}
              </span>
            </div>

            <div class="expiry-track" aria-hidden="true">
              <i
                :style="{ width: Math.min(100, secondsLeft(it.expiresAt) / 120 * 100) + '%' }"
                :class="{ urgent: secondsLeft(it.expiresAt) <= 20 }"
              />
            </div>

            <ApprovalReason v-if="it.approvalReason" :reason="it.approvalReason" class="trigger" />
            <pre class="approval-command" tabindex="0" aria-label="请求内容">{{ it.command }}</pre>
            <p v-if="it.preview?.truncated" class="preview-note">预览已截断，请核对可见内容和目标后再决定。</p>
            <details v-if="it.preview?.targets.length" class="approval-preview" :open="isConfirming(it) || undefined">
              <summary>目标服务器（{{ it.preview.targets.length }}）</summary>
              <ul><li v-for="(target, index) in it.preview.targets" :key="index">{{ target }}</li></ul>
            </details>
            <details v-if="it.preview?.changes" class="approval-preview">
              <summary>查看文件变更预览</summary>
              <pre class="approval-command" tabindex="0" aria-label="文件变更">{{ it.preview.changes }}</pre>
            </details>
            <ApprovalReviewNote v-if="it.aiNote" class="approval-review" :note="it.aiNote" :approval-reason="it.approvalReason" />
            <n-alert v-if="errors.has(it.id)" type="error" class="approval-error">{{ errors.get(it.id) }}</n-alert>

            <div v-if="isConfirming(it)" class="approval-actions">
              <span class="grant-warning" role="status">批准本次执行，并为 {{ it.rememberCount }} 台服务器保存授权。以后相同命令和参数可免审批执行，可在「长期授权」中撤销。</span>
              <n-button size="small" type="warning" :loading="deciding.has(it.id)" :disabled="paused || deciding.has(it.id)"
                @click="decide(it, true, true)">确认总是允许</n-button>
              <n-button size="small" :disabled="deciding.has(it.id)" @click="confirming = null">取消</n-button>
            </div>
            <div v-else :key="it.revision" class="approval-actions">
              <n-button v-if="it.requestId" text size="small" type="primary" @click="emit('task', it.requestId)">查看本次任务</n-button>
              <span class="hint">
                <template v-if="it.rememberCount">批准执行仅限本次</template>
                <template v-else-if="it.aiNote?.verdict === 'pending'">审查完成后再判断能否长期授权</template>
                <template v-else>仅限本次审批</template>
                · 到期自动拒绝
              </span>
              <n-button size="small" :disabled="paused || deciding.has(it.id) || !secondsLeft(it.expiresAt)"
                :loading="deciding.get(it.id) === false" @click="decide(it, false)">拒绝</n-button>
              <n-button size="small" type="warning" secondary :disabled="paused || deciding.has(it.id) || !secondsLeft(it.expiresAt)"
                :loading="deciding.get(it.id) === true" @click="decide(it, true)">批准执行</n-button>
              <n-button v-if="it.rememberCount && !it.preview?.truncated" size="small" secondary
                :disabled="paused || deciding.has(it.id) || !secondsLeft(it.expiresAt)" @click="offerGrant(it)">总是允许</n-button>
            </div>
          </article>
        </div>
      </section>
    </Transition>
  </div>
</template>

<style scoped>
.nexus-portal-layer {
  position: fixed;
  inset: 0;
  z-index: 315;
  pointer-events: none;
}

.nexus-beam-svg {
  position: fixed;
  inset: 0;
  width: 100vw;
  height: 100vh;
  pointer-events: none;
  z-index: 315;
}
.beam-ring {
  transform-box: fill-box;
  transform-origin: center;
  animation: beam-ring-pulse 2.2s ease-out infinite;
}
@keyframes beam-ring-pulse {
  0% { transform: scale(0.85); opacity: 0.9; }
  100% { transform: scale(2.1); opacity: 0; }
}

.nexus-approval-portal {
  position: fixed;
  z-index: 320;
  display: flex;
  flex-direction: column;
  pointer-events: auto;
  border-radius: 16px;
  border: 1px solid rgba(114, 208, 255, 0.36);
  background: linear-gradient(165deg, rgba(13, 25, 44, 0.9), rgba(8, 16, 30, 0.94));
  backdrop-filter: blur(26px);
  -webkit-backdrop-filter: blur(26px);
  box-shadow:
    0 28px 64px -20px rgba(0, 0, 0, 0.92),
    0 0 38px -10px rgba(92, 200, 255, 0.36),
    inset 0 1px 0 rgba(210, 240, 255, 0.22);
  overflow: hidden;
}
.nexus-approval-portal.is-amber {
  border-color: rgba(255, 190, 92, 0.56);
  box-shadow:
    0 28px 64px -20px rgba(0, 0, 0, 0.92),
    0 0 42px -10px rgba(255, 190, 92, 0.42),
    inset 0 1px 0 rgba(255, 232, 188, 0.28);
}

/* 从光球涌出的弹性缩放过渡（避免 filter: blur 触发软件光栅化） */
.nexus-emerge-enter-active {
  transition: transform 340ms cubic-bezier(0.22, 1.18, 0.36, 1), opacity 220ms ease;
}
.nexus-emerge-leave-active {
  transition: transform 200ms ease-in, opacity 180ms ease;
}
.nexus-emerge-enter-from {
  opacity: 0;
  transform: scale(0.18) translateY(24px);
}
.nexus-emerge-leave-to {
  opacity: 0;
  transform: scale(0.22) translateY(20px);
}
@media (prefers-reduced-motion: reduce) {
  .beam-ring { animation: none; }
  .nexus-emerge-enter-active,
  .nexus-emerge-leave-active {
    transition: opacity 120ms ease;
  }
  .nexus-emerge-enter-from,
  .nexus-emerge-leave-to {
    transform: none;
  }
}

.portal-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 12px 14px;
  border-bottom: 1px solid rgba(148, 197, 255, 0.14);
  background: rgba(18, 34, 58, 0.45);
  flex: none;
}
.nexus-approval-portal.is-amber .portal-header {
  border-bottom-color: rgba(255, 190, 92, 0.2);
  background: rgba(54, 36, 14, 0.34);
}
.portal-title,
.portal-tools,
.approval-head,
.approval-target,
.approval-actions,
.approval-clock {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.portal-title { min-width: 0; flex-wrap: nowrap; }
.portal-title h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
  color: #edf6ff;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.portal-orb {
  width: 24px;
  height: 24px;
  flex: none;
  display: grid;
  place-items: center;
  border-radius: 999px;
  background: rgba(92, 225, 255, 0.18);
  color: #8ee8ff;
  box-shadow: 0 0 14px -2px rgba(92, 225, 255, 0.65);
}
.nexus-approval-portal.is-amber .portal-orb {
  background: rgba(255, 190, 92, 0.22);
  color: #ffd38c;
  box-shadow: 0 0 16px -2px rgba(255, 190, 92, 0.72);
}
.portal-tools { flex: none; flex-wrap: nowrap; }
.portal-close {
  width: 28px;
  height: 28px;
  display: grid;
  place-items: center;
  border: 1px solid rgba(148, 197, 255, 0.18);
  border-radius: 8px;
  background: rgba(14, 26, 44, 0.55);
  color: #9cb3cf;
  cursor: pointer;
}
.portal-close:hover {
  border-color: rgba(148, 197, 255, 0.52);
  color: #f1f7ff;
  background: rgba(28, 48, 76, 0.75);
}

.portal-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 12px 14px 14px;
  overflow-y: auto;
  min-height: 0;
}

.approval-total {
  padding: 0 7px;
  border-radius: 6px;
  background: rgba(148, 197, 255, 0.16);
  font: 600 12px/20px var(--mono);
  color: #e2f2ff;
}
.nexus-approval-portal.is-amber .approval-total {
  background: rgba(255, 190, 92, 0.22);
  color: #ffe0a8;
}

.approval-item {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px;
  border-radius: 12px;
  border: 1px solid rgba(255, 190, 92, 0.34);
  background: rgba(10, 18, 32, 0.78);
  box-shadow: 0 12px 28px -18px rgba(0, 0, 0, 0.85), inset 0 1px 0 rgba(255, 222, 168, 0.14);
}
.approval-item.is-target {
  border-color: var(--accent);
  box-shadow: 0 0 0 2px var(--accent-soft), 0 0 22px -10px var(--glow-accent);
  outline: none;
}
.approval-head {
  justify-content: space-between;
  gap: 8px;
}
.approval-target { overflow-wrap: anywhere; font-weight: 600; font-size: 13.5px; }
.approval-clock { gap: 4px; font: 12px var(--mono); color: var(--warning); white-space: nowrap; }
.approval-clock.urgent { color: var(--danger); }
.expiry-track { height: 3px; overflow: hidden; border-radius: 3px; background: var(--line); }
.expiry-track i { display: block; height: 100%; background: var(--warning); transition: width .3s ease; }
.expiry-track .urgent { background: var(--danger); }
.approval-item .trigger { margin: 0; }
.approval-command {
  margin: 0;
  padding: 10px 12px;
  border-radius: var(--radius-control);
  background: var(--canvas);
  border: 1px solid var(--line-soft);
  line-height: 1.55;
  font-size: 13px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  max-height: 22vh;
  overflow: auto;
}
.preview-note { margin: 2px 0; color: var(--warning); font-size: 12.5px; }
.approval-preview { overflow-wrap: anywhere; font-size: 12.5px; }
.approval-preview summary { cursor: pointer; width: fit-content; color: var(--accent); }
.approval-preview pre { margin-top: 6px; }
.approval-review { font-size: 12.5px; color: var(--emphasis); }
.approval-actions {
  border-top: 1px solid var(--line-soft);
  padding-top: 10px;
}
.approval-actions .hint { margin: 0 auto 0 0; font-size: 12px; }
.grant-warning { flex: 1 1 240px; color: var(--warning); line-height: 1.55; font-size: 12.5px; }
.approval-error { margin-top: 2px; }
.approval-empty {
  display: grid;
  place-items: center;
  padding-block: 28px;
}
</style>
