<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ArrowBackOutline, ChevronForwardOutline, CloseOutline, OpenOutline } from "@vicons/ionicons5";
import { api, type PelicanApproval } from "../api";

const props = defineProps<{
  panel: boolean;
  deadlines: { id: string; at: number }[];
  count: number;
  now: number;
}>();
defineEmits<{ back: []; dismiss: [] }>();

const items = shallowRef<PelicanApproval[]>([]);
const focused = ref(false);
const loading = ref(false);
const error = ref(false);
const opening = ref(false);
let revision = 0;
let disposed = false;
let stopFocus: (() => void) | undefined;

// 按编号定位，列表变化时绝不把操作改投相同位置的另一项。
const rows = computed(() => {
  const live = new Set(props.deadlines.filter(it => it.at > props.now).map(it => it.id));
  return items.value
    .filter(it => live.has(it.id) && Date.parse(it.expiresAt) > props.now)
    .sort((a, b) => Date.parse(a.expiresAt) - Date.parse(b.expiresAt));
});

function remaining(item: PelicanApproval) {
  return Math.max(0, Math.ceil((Date.parse(item.expiresAt) - props.now) / 1000));
}

function clear() {
  revision++;
  items.value = [];
  loading.value = error.value = false;
}

async function refresh() {
  if (disposed || !focused.value) return;
  const version = ++revision;
  loading.value = true;
  error.value = false;
  try {
    const result = await api.pelicanApprovals();
    if (version === revision) items.value = result;
  } catch {
    if (version === revision) {
      items.value = [];
      error.value = true;
    }
  } finally {
    if (version === revision) loading.value = false;
  }
}

async function open(item?: PelicanApproval) {
  if (opening.value) return;
  if (item && (!focused.value || Date.parse(item.expiresAt) <= Date.now())) return;
  opening.value = true;
  try {
    await api.showMainWindow(item ? "approval:" + item.id : "approvals");
  } catch {
    clear();
    error.value = true;
  } finally {
    opening.value = false;
  }
}

function focus() {
  if (disposed || (focused.value && !error.value)) return;
  focused.value = true;
  void refresh();
}

function blur() {
  focused.value = false;
  clear();
}

// 主窗口可见性与 WebView 焦点事件的先后顺序因平台而异。失焦时立即丢弃请求和摘要。
watch(() => props.deadlines, refresh);
onMounted(() => {
  window.addEventListener("focus", focus);
  window.addEventListener("blur", blur);
  const native = getCurrentWindow();
  const initial = revision;
  void native.onFocusChanged(({ payload }) => {
    if (payload) focus();
    else blur();
  }).then(async stop => {
    if (disposed) return stop();
    stopFocus = stop;
    // 原生窗口可能在挂载前就已聚焦，迟到的快照不得覆盖失焦事件。
    if (revision !== initial) return;
    const active = await native.isFocused();
    if (active && revision === initial) focus();
  }).catch(() => {});
  if (document.hasFocus()) focus();
});
onUnmounted(() => {
  disposed = true;
  clear();
  window.removeEventListener("focus", focus);
  window.removeEventListener("blur", blur);
  stopFocus?.();
});
</script>

<template>
  <section class="pelican-approvals" aria-label="待审批请求">
    <header :data-tauri-drag-region="panel ? undefined : ''">
      <button type="button" aria-label="返回鹈鹕" title="返回鹈鹕" @click="$emit('back')"><ArrowBackOutline /></button>
      <strong>待审批</strong><span class="total">{{ count > 99 ? "99+" : count }}</span>
      <button type="button" class="open-center" aria-label="审批中心" title="打开审批中心" @click="open()">
        全部<OpenOutline />
      </button>
      <button v-if="panel" type="button" aria-label="收起面板" title="收起面板 (Esc)" @click="$emit('dismiss')"><CloseOutline /></button>
    </header>
    <div v-if="rows.length" class="queue" :class="{ single: rows.length === 1 }">
      <button v-for="item in rows" :key="item.id" type="button" class="approval-row" :disabled="opening"
        :aria-label="`在审批中心查看 ${item.serverName}，${item.command}，剩余 ${remaining(item)} 秒`"
        @click="open(item)">
        <span class="target">
          <strong dir="auto">{{ item.serverName || "全局操作" }}</strong>
          <time :class="{ urgent: remaining(item) <= 20 }" :datetime="item.expiresAt">{{ remaining(item) }} 秒</time>
        </span>
        <span class="summary" dir="auto">{{ item.command || "在审批中心核对详情" }}</span>
        <span v-if="rows.length === 1" class="detail">核对详情<ChevronForwardOutline /></span>
        <ChevronForwardOutline v-else class="chevron" />
      </button>
    </div>
    <div v-else class="empty" role="status">
      <template v-if="!focused">点击面板查看待审批请求</template>
      <template v-else-if="error">暂时无法查看请求<button type="button" @click="refresh">重试</button></template>
      <template v-else>{{ loading ? "正在读取审批摘要…" : "暂无待审批请求" }}</template>
    </div>
  </section>
</template>

<style scoped>
.pelican-approvals {
  display: flex; flex-direction: column; height: 100%; overflow: hidden; border-radius: 17px;
  border: 1px solid #506381; background: var(--sidebar); box-shadow: 0 1px 2px #060f2066;
}
button { display: flex; align-items: center; padding: 0; border: 0; cursor: pointer; color: inherit; background: transparent; }
button:hover { background: var(--accent-soft); }
button:disabled { cursor: wait; }
svg { width: 16px; height: 16px; flex: none; }
header {
  display: flex; align-items: center; gap: 4px; height: 34px; flex: none; padding: 0 6px;
  background: var(--surface-raised); border-bottom: 1px solid var(--control-line);
}
header[data-tauri-drag-region] { cursor: grab; }
header button { height: 24px; min-width: 24px; justify-content: center; border-radius: 6px; }
header strong, .total { pointer-events: none; }
.total { padding: 1px 5px; border-radius: 6px; background: #ffcb791c; color: var(--warning); font: 600 11px var(--mono); }
.open-center { gap: 3px; color: var(--accent); margin-left: auto; font-size: 11px; padding-inline: 4px; }
.open-center svg, .detail svg { width: 13px; height: 13px; }
.queue {
  flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain;
  scroll-snap-type: y proximity; scrollbar-width: thin;
}
.queue::-webkit-scrollbar { display: block; width: 4px; }
.approval-row {
  width: 100%; height: 50%; padding: 5px 22px 5px 11px; gap: 4px; position: relative; scroll-snap-align: start;
  flex-direction: column; align-items: stretch; text-align: left; justify-content: center;
}
.approval-row + .approval-row { border-top: 1px solid var(--line); }
.target, .detail { display: flex; align-items: center; gap: 5px; }
.target strong, .summary { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.target strong { min-width: 0; }
time { flex: none; font-size: 11px; font-variant-numeric: tabular-nums; color: var(--warning); margin-left: auto; }
time.urgent { color: var(--danger); }
.summary { font: 11px/16px var(--mono); color: var(--emphasis); }
.chevron { position: absolute; right: 5px; width: 13px; color: var(--muted); }
.single .approval-row { height: 100%; padding: 8px 12px; justify-content: flex-start; gap: 6px; }
.single .target strong { font-size: 13px; }
.single .summary { white-space: normal; overflow-wrap: anywhere; display: -webkit-box; -webkit-line-clamp: 3; -webkit-box-orient: vertical; }
.detail { margin-top: auto; align-self: flex-end; color: var(--accent); }
.empty { flex: 1; display: grid; place-content: center; justify-items: center; gap: 6px; color: var(--muted); }
.empty button { color: var(--accent); padding: 4px 10px; border-radius: 6px; }
</style>
