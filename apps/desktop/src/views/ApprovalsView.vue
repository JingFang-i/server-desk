<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import { NAlert, NButton, NCard, NEmpty, NIcon, NSpin, NTag, useMessage } from "naive-ui";
import { CheckmarkCircleOutline, RefreshOutline, ServerOutline, TimerOutline } from "@vicons/ionicons5";

import { api, type PendingApproval } from "../api";
import { useApprovalPause } from "../composables/useApprovalPause";
import ApprovalReason from "../components/ApprovalReason.vue";
import ApprovalReviewNote from "../components/ApprovalReviewNote.vue";
import CommandGrants from "../components/CommandGrants.vue";

const emit = defineEmits<{ updated: []; openAudit: []; task: [id: string] }>();
const lastTask = ref("");
const message = useMessage();
const items = ref<PendingApproval[]>([]);
const loading = ref(true);
const loadError = ref(false);
const now = ref(Date.now());
const deciding = reactive(new Map<string, boolean>());
const { paused, pause } = useApprovalPause();
const confirming = ref<Pick<PendingApproval, "id" | "revision"> | null>(null);
function isConfirming(item: PendingApproval) {
  return confirming.value?.id === item.id && confirming.value.revision === item.revision
    && !!item.rememberCount && !item.preview?.truncated && secondsLeft(item.expiresAt) > 0;
}
function offerGrant(item: PendingApproval) {
  if (paused.value || deciding.has(item.id)) return;
  confirming.value = { id: item.id, revision: item.revision };
  pause();
}
const errors = reactive(new Map<string, string>());
const handled = new Set<string>();
let timer: number | undefined;
const props = defineProps<{ snapshot?: PendingApproval[] | null; focusRequest?: { id: string } | null }>();
const page = ref<HTMLElement>();
const targetId = ref("");
const missingTarget = ref(false);
let located: { id: string } | null = null;

function secondsLeft(expiresAt: string) {
  return Math.max(0, Math.ceil((Date.parse(expiresAt) - now.value) / 1000));
}

const sorted = computed(() => [...items.value].sort(
  (a, b) => Date.parse(a.expiresAt) - Date.parse(b.expiresAt),
));

// 全局提醒负责订阅与兜底轮询，审批页只消费同一份快照。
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
    const target = page.value?.querySelector<HTMLElement>(".approval-item.is-target, .missing-target");
    target?.focus({ preventScroll: true });
    target?.scrollIntoView({ block: "center" });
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

onMounted(() => {
  refresh();
  timer = window.setInterval(() => { now.value = Date.now(); }, 1000);
});
onUnmounted(() => window.clearInterval(timer));
</script>

<template>
  <div ref="page" class="page approvals-page">
    <div class="toolbar approval-toolbar">
      <h2>待处理请求 <span class="approval-total">{{ loadError ? "—" : items.length }}</span></h2>
      <CommandGrants />
      <n-button :loading="loading" @click="refresh">
        <template #icon><n-icon :component="RefreshOutline" /></template>
        刷新
      </n-button>
    </div>
    <n-button v-if="lastTask" secondary style="align-self:flex-start" @click="emit('task', lastTask)">查看刚处理的任务</n-button>
    <n-alert v-if="loadError" type="error" title="暂时无法刷新审批">
      已隐藏旧请求。请刷新后再处理审批。
    </n-alert>
    <n-alert v-if="missingTarget" type="warning" class="missing-target" tabindex="-1">
      从鹈鹕查看的请求已过期或已处理，请在审计日志中核对结果。
    </n-alert>
    <n-card v-if="loading || (!items.length && !loadError)" class="approval-empty">
      <n-spin v-if="loading" description="正在读取审批…" />
      <n-empty v-else description="暂无待审批请求">
        <template #icon><n-icon :component="CheckmarkCircleOutline" color="var(--success)" /></template>
        <template #extra><n-button secondary @click="emit('openAudit')">查看审计日志</n-button></template>
      </n-empty>
    </n-card>
    <n-card v-for="it in sorted" :key="it.id" class="approval-item" size="small"
      :class="{ 'is-target': it.id === targetId }" :tabindex="it.id === targetId ? -1 : undefined">
      <template #header>
        <div class="approval-target">
          <n-icon :component="ServerOutline" color="var(--accent)" size="19" />
          <span>{{ it.serverName }}</span>
          <n-tag size="small" type="warning" :bordered="false">AI 请求</n-tag>
        </div>
      </template>
      <template #header-extra>
        <span class="approval-clock" :class="{ urgent: secondsLeft(it.expiresAt) <= 20 }">
          <n-icon :component="TimerOutline" size="16" />
          {{ secondsLeft(it.expiresAt) ? `剩余 ${secondsLeft(it.expiresAt)} 秒` : "已过期" }}
        </span>
      </template>
      <div class="expiry-track" aria-hidden="true"><i :style="{ width: Math.min(100, secondsLeft(it.expiresAt) / 120 * 100) + '%' }"
        :class="{ urgent: secondsLeft(it.expiresAt) <= 20 }" /></div>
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
      <template #footer>
        <div v-if="isConfirming(it)" class="approval-actions">
          <span class="grant-warning" role="status">批准本次执行，并为 {{ it.rememberCount }} 台服务器保存授权。以后相同命令和参数可免审批执行，可在「长期授权」中撤销。</span>
          <n-button type="warning" :loading="deciding.has(it.id)" :disabled="paused || deciding.has(it.id)"
            @click="decide(it, true, true)">确认总是允许</n-button>
          <n-button :disabled="deciding.has(it.id)" @click="confirming = null">取消</n-button>
        </div>
        <div v-else :key="it.revision" class="approval-actions">
          <n-button v-if="it.requestId" text type="primary" @click="emit('task', it.requestId)">查看本次任务</n-button>
          <span class="hint">
            <template v-if="it.rememberCount">批准执行仅限本次</template>
            <template v-else-if="it.aiNote?.verdict === 'pending'">审查完成后再判断能否长期授权</template>
            <template v-else>仅限本次审批</template>
            · 倒计时结束后自动拒绝
          </span>
          <n-button :disabled="paused || deciding.has(it.id) || !secondsLeft(it.expiresAt)"
            :loading="deciding.get(it.id) === false" @click="decide(it, false)">拒绝</n-button>
          <n-button type="warning" secondary :disabled="paused || deciding.has(it.id) || !secondsLeft(it.expiresAt)"
            :loading="deciding.get(it.id) === true" @click="decide(it, true)">批准执行</n-button>
          <n-button v-if="it.rememberCount && !it.preview?.truncated" secondary
            :disabled="paused || deciding.has(it.id) || !secondsLeft(it.expiresAt)" @click="offerGrant(it)">总是允许</n-button>
        </div>
      </template>
    </n-card>
  </div>
</template>

<style scoped>
.approvals-page { max-width: 1060px; margin-inline: auto; }
.approval-toolbar { justify-content: space-between; }
.approval-toolbar h2, .approval-target, .approval-actions, .approval-clock {
  display: flex; align-items: center; gap: 9px; flex-wrap: wrap;
}
.approval-toolbar h2 { font-size: 16px; margin: 0 auto 0 0; }
.grant-warning { flex: 1 1 300px; color: var(--warning); line-height: 1.65; }
.approval-total { padding: 0 8px; border-radius: 6px; background: var(--surface-raised); font: 13px/22px var(--mono); }
.approval-target { overflow-wrap: anywhere; padding-right: 12px; }
.approval-item.is-target { border-color: var(--accent); box-shadow: 0 0 0 3px var(--accent-soft); }
.approval-clock { gap: 5px; font: 13px var(--mono); color: var(--warning); white-space: nowrap; }
.approval-clock.urgent { color: var(--danger); }
.expiry-track { height: 3px; overflow: hidden; border-radius: 3px; background: var(--line); margin-bottom: 14px; }
.expiry-track i { display: block; height: 100%; background: var(--warning); transition: width .3s ease; }
.expiry-track .urgent { background: var(--danger); }
.approval-item .trigger { margin-bottom: 10px; }
.approval-command {
  margin: 0; padding: 12px 14px; border-radius: var(--radius-control); background: var(--canvas);
  border: 1px solid var(--line-soft); line-height: 1.65;
  font-size: 14px; white-space: pre-wrap; overflow-wrap: anywhere; max-height: 28vh; overflow: auto;
}
.preview-note { margin: 10px 0; color: var(--warning); }
.approval-preview { margin-top: 10px; overflow-wrap: anywhere; }
.approval-preview summary { cursor: pointer; width: fit-content; color: var(--accent); }
.approval-preview pre { margin-top: 8px; }
.approval-review { margin-top: 14px; font-size: 13px; color: var(--emphasis); }
.approval-actions { border-top: 1px solid var(--line-soft); padding-top: 12px; }
.approval-actions .hint { margin: 0 auto 0 0; }
.approval-error { margin-top: 10px; }
.approval-empty { text-align: center; padding-block: clamp(40px, 12vh, 110px); }
</style>
