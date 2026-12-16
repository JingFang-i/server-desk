<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ChevronBackOutline, ChevronForwardOutline, CloseOutline, OpenOutline, TimeOutline } from "@vicons/ionicons5";
import { api, type PelicanApproval } from "../api";
import { useApprovalPause } from "../composables/useApprovalPause";
import ApprovalReviewNote from "./ApprovalReviewNote.vue";
import PelicanPet from "./PelicanPet.vue";

const props = defineProps<{
  panel: boolean;
  deadlines: { id: string; at: number }[];
  now: number;
}>();
const emit = defineEmits<{ back: []; dismiss: []; update: [] }>();
const items = shallowRef<PelicanApproval[]>([]);
const focused = ref(false);
const loading = ref(false);
const deciding = ref(false);
const error = ref("");
const selected = ref("");
const armed = ref("");
const remember = ref(false);
const body = ref<HTMLElement>();
const heading = ref<HTMLElement>();
const clipped = ref(false);
const read = ref(false);
const { paused, pause } = useApprovalPause();
let revision = 0;
let disposed = false;
let stopFocus: (() => void) | undefined;

// 固定当前请求，新增和其他窗口已处理的请求不会继承用户的确认。
const rows = computed(() => {
  const live = new Set(props.deadlines.filter(it => it.at > props.now).map(it => it.id));
  return items.value.filter(it => live.has(it.id) && Date.parse(it.expiresAt) > props.now)
    .sort((a, b) => Date.parse(a.expiresAt) - Date.parse(b.expiresAt));
});
const active = computed(() => rows.value.find(it => it.id === selected.value) ?? rows.value[0]);
const position = computed(() => rows.value.findIndex(it => it.id === active.value?.id));
const key = computed(() => active.value ? active.value.id + "/" + active.value.revision : "");
const seconds = computed(() => active.value ? Math.max(0, Math.ceil((Date.parse(active.value.expiresAt) - props.now) / 1000)) : 0);
const confirming = computed(() => !!key.value && key.value === armed.value);
const blocked = computed(() => deciding.value || loading.value || !focused.value);
const decisionBlocked = computed(() => blocked.value || paused.value);
const targets = computed(() => {
  const item = active.value;
  const names = item?.preview?.targets ?? [];
  // 较长的服务器名称会在标题栏省略，正文必须能看清完整的脱敏目标。
  if (names.length > 1 || (names.length && names[0] !== item?.serverName)) return names;
  return item?.serverName && clipped.value ? [item.serverName] : [];
});

function checkRead() {
  const el = body.value;
  read.value = !!el && el.scrollHeight - el.scrollTop - el.clientHeight < 3;
  if (!read.value) armed.value = "";
}
watch(key, (_next, old) => {
  armed.value = "";
  remember.value = false;
  read.value = false;
  selected.value = active.value?.id ?? "";
  // 上一条的确认按钮与下一条的拒绝按钮位置重叠，连续点击不能跨请求生效。
  if (old) pause();
}, { flush: "sync" });
// 同步作废旧确认，等本条正文真正挂载后再量高度。尺寸不变时不会有 resize 事件兜底。
watch(body, (el, _old, cleanup) => {
  if (!el) return;
  el.scrollTop = 0;
  const measure = () => {
    if (body.value !== el) return;
    const label = heading.value;
    const overflow = !!label && label.scrollWidth > label.clientWidth;
    if (clipped.value === overflow) return checkRead();
    clipped.value = overflow;
    read.value = false;
    void nextTick(checkRead);
  };
  measure();
  const observer = new ResizeObserver(measure);
  observer.observe(el);
  if (heading.value) observer.observe(heading.value);
  cleanup(() => observer.disconnect());
}, { flush: "post" });

function step(by: number) {
  if (blocked.value || !rows.value.length) return;
  selected.value = rows.value[(position.value + by + rows.value.length) % rows.value.length].id;
}

function clear() {
  revision++;
  items.value = [];
  armed.value = error.value = "";
  loading.value = false;
}

async function refresh() {
  if (disposed || !focused.value) return;
  const version = ++revision;
  loading.value = true;
  error.value = "";
  try {
    const result = await api.pelicanApprovals();
    if (version === revision) items.value = result;
  } catch {
    if (version === revision) {
      items.value = [];
      error.value = "未能核对请求，请重试";
    }
  } finally {
    if (version === revision) loading.value = false;
  }
}

async function openMain() {
  const item = active.value;
  armed.value = "";
  try {
    await api.showMainWindow(item ? "approval:" + item.id : "approvals");
    emit("back");
  } catch {
    error.value = "无法打开审批中心";
  }
}

function arm(always: boolean) {
  if (decisionBlocked.value || !read.value || !active.value || active.value.preview?.truncated) return;
  if (always && !active.value.rememberCount) return;
  error.value = "";
  remember.value = always;
  armed.value = key.value;
  if (always) pause();
}

async function decide(approve: boolean) {
  const item = active.value;
  if (!item || decisionBlocked.value || Date.parse(item.expiresAt) <= Date.now()) return;
  if (approve && (!confirming.value || !read.value || item.preview?.truncated)) return;
  const always = approve && remember.value;
  if (always && !item.rememberCount) return;
  deciding.value = true;
  armed.value = "";
  try {
    await api.pelicanDecide(item.id, approve, item.revision, always);
    // 事件和回执可能先后到达。只移除刚刚决定的那一项。
    if (!disposed) {
      items.value = items.value.filter(row => row.id !== item.id);
      emit("update");
    }
  } catch {
    if (!disposed && focused.value) {
      await refresh();
      if (focused.value) error.value = always ? "请核对长期授权" : "请求已变化，请重新核对";
    }
    emit("update");
  } finally {
    deciding.value = false;
  }
}

function focus() {
  if (disposed || (focused.value && !error.value)) return;
  focused.value = true;
  void refresh();
}
function blur() {
  if (disposed) return;
  focused.value = false;
  clear();
  emit("back");
}

// 失焦立即抹去详情，废弃失焦前启动的请求，避免晚到的响应再次显示命令。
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
    if (revision !== initial) return;
    const visible = await native.isFocused();
    if (visible && revision === initial) focus();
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
    <div class="speech" :class="{ urgent: active && seconds <= 20 }">
      <svg class="speech-tail" viewBox="0 0 40 22" aria-hidden="true">
        <path d="M1 2Q13 17 37 18Q27 10 27 2" fill="var(--paper)" stroke="var(--ink)" stroke-width="2" stroke-linejoin="round" />
      </svg>
      <header>
        <span class="status">待审批</span>
        <strong ref="heading" dir="auto" :title="active?.serverName">{{ active?.serverName || (active ? "全局操作" : "ServerDesk") }}</strong>
        <time v-if="active" :datetime="active.expiresAt"><TimeOutline />{{ seconds }} 秒</time>
        <button type="button" :aria-label="panel ? '收起面板' : '收起审批'" title="收起 (Esc)"
          @click="panel ? emit('dismiss') : emit('back')"><CloseOutline /></button>
      </header>
      <div v-if="active" :key="key" ref="body" class="approval-body" tabindex="0" aria-label="核对请求内容" @scroll="checkRead">
        <pre class="approval-command" dir="ltr" aria-label="待审批命令">{{ active.command }}</pre>
        <div v-if="targets.length" class="targets">目标（{{ targets.length }}）<p v-for="(target, i) of targets" :key="i" dir="auto">{{ target }}</p></div>
        <p v-if="active.approvalReason" class="reason">{{ active.approvalReason }}</p>
        <ApprovalReviewNote v-if="active.aiNote" :note="active.aiNote" :approval-reason="active.approvalReason" />
        <template v-if="active.preview?.changes">
          <b>文件变更</b>
          <pre dir="ltr" class="changes">{{ active.preview.changes }}</pre>
        </template>
        <p v-if="active.preview?.truncated" class="warning">预览已截断，请到审批中心核对后决定。</p>
      </div>
      <div v-else class="placeholder" role="status">
        <button v-if="!focused" @click="focus">点击面板查看待审批请求</button>
        <button v-else-if="error" @click="refresh">{{ error }} · 重试</button>
        <span v-else>{{ loading || deciding ? "正在核对请求…" : "请求已结束" }}</span>
      </div>
      <footer v-if="active" :key="key + (confirming ? 'confirm' : 'default')">
        <span class="decision-tip" :class="{ warning: error }" role="status">
          {{ error || (confirming ? remember ? `记住 ${active.rememberCount} 台，命令和参数相同免审批` : "仅批准这一次" : !read ? "向下滚动核对 ↓" : active.preview?.truncated ? "内容不完整" : "请核对目标和命令") }}
        </span>
        <template v-if="confirming">
          <!-- 把最终确认放到不同位置，避免连击通过两次确认。 -->
          <button class="accept" :disabled="decisionBlocked" @click="decide(true)">{{ remember ? "确认总是允许" : "确认批准" }}</button>
          <button class="cancel" @click="armed = ''">取消</button>
        </template>
        <template v-else>
          <button class="deny" :disabled="decisionBlocked" @click="decide(false)">拒绝</button>
          <button v-if="active.preview?.truncated" class="accept" @click="openMain">去核对</button>
          <button v-else class="accept" :disabled="decisionBlocked || !read" @click="arm(false)">批准</button>
          <button v-if="active.rememberCount && !active.preview?.truncated" class="remember" :disabled="decisionBlocked || !read" @click="arm(true)">总是允许</button>
        </template>
      </footer>
    </div>
    <div class="dock">
      <button class="center" aria-label="审批中心" @click="openMain">审批中心<OpenOutline /></button>
      <div v-if="rows.length > 1" class="pager">
        <button aria-label="上一条审批" :disabled="blocked" @click="step(-1)"><ChevronBackOutline /></button>
        <span>{{ position + 1 }} / {{ rows.length }}</span>
        <button aria-label="下一条审批" :disabled="blocked" @click="step(1)"><ChevronForwardOutline /></button>
      </div>
    </div>
    <div class="speaker" aria-hidden="true">
      <PelicanPet task="idle" answering :urgent="seconds <= 20" />
    </div>
  </section>
</template>

<style scoped>
.pelican-approvals {
  --ink: #19394a; --paper: #fffaf0; position: relative; height: 100%; color: var(--ink);
  font-size: 12px; filter: drop-shadow(0 2px 2px #08172545); isolation: isolate;
}
.speech {
  position: absolute; inset: 3px 3px 57px; border-radius: 22px; border: 2px solid var(--ink);
  background: var(--paper); display: flex; flex-direction: column; padding: 9px 12px 10px;
}
.speech-tail { position: absolute; right: 65px; bottom: -19px; width: 40px; height: 22px; }
button, header, time, footer, .dock, .pager { display: flex; align-items: center; gap: 6px; }
button {
  flex: none; border: 0; justify-content: center; color: inherit; font: inherit; background: transparent;
  min-width: 26px; height: 26px; border-radius: 9px; cursor: pointer; padding: 0; font-weight: 650;
}
button:hover { background: #173e5314; }
button:disabled { opacity: .45; cursor: default; }
button:focus-visible, .approval-body:focus-visible { outline: 2px solid #3697d0; outline-offset: -2px; }
button svg, time svg { width: 16px; height: 16px; }
header { margin-bottom: 7px; }
.status { color: #80401a; background: #ffdf9f; border-radius: 9px; font-weight: 700; padding: 4px 7px; }
strong { flex: 1; font-size: 14px; white-space: nowrap; text-overflow: ellipsis; overflow: hidden; }
time { color: #486677; gap: 3px; font-variant-numeric: tabular-nums; font-weight: 600; }
.urgent time, .speech .warning { color: #ae3545; }
.approval-body {
  flex: 1; min-height: 0; overflow-y: auto; overflow-wrap: anywhere; user-select: text; -webkit-user-select: text;
  scrollbar-width: thin; scrollbar-color: #abc0c7 transparent; padding-inline-end: 3px; line-height: 1.5;
}
pre {
  margin: 0 0 7px; border-radius: 11px; padding: 9px 11px; white-space: pre-wrap; overflow-wrap: anywhere;
  font: 13px/1.55 var(--mono); unicode-bidi: isolate; tab-size: 2; color: #f6faf5; background: #162f40;
}
.changes { background: #e8f1ec; color: #143e3c; font-size: 12px; }
p, .targets { margin: 0 0 5px; }
.reason { color: #713a24; font-weight: 600; }
.approval-body :deep(.n-tag[data-kind=warning]) { color: #77480a; }
.approval-body :deep(.n-tag[data-kind=success]) { color: #08634d; }
.approval-body :deep(.n-tag[data-kind=error]) { color: #9a2942; }
.placeholder { flex: 1; display: grid; place-items: center; }
footer { flex: none; border-top: 1px solid #e1ded2; padding-top: 8px; margin-top: 6px; }
footer button { border-radius: 10px; font-size: 13px; height: 32px; min-width: 67px; padding: 0 12px; }
.decision-tip { flex: 1; font-size: 12px; color: #425f6e; font-weight: 550; }
.accept { color: white; background: #126754; }
.accept:not(:disabled):hover { background: #075849; }
.deny { color: #a42f3d; background: #fce5e0; }
.deny:not(:disabled):hover { background: #fad2c9; }
.cancel { background: #e5edf0; }
.remember { color: #754116; background: #ffe6b5; padding-inline: 8px; }
.remember:not(:disabled):hover { background: #ffda94; }
footer:has(.remember) button { min-width: 48px; padding-inline: 8px; }
.speaker { position: absolute; bottom: 0; right: 1px; width: 77px; height: 67px; transform: scaleX(-1); }
.dock { position: absolute; bottom: 11px; left: 12px; gap: 9px; }
.pager, .center {
  border-radius: 14px; background: #162f40; color: #fffaf0; height: 28px; font-variant-numeric: tabular-nums;
}
.center { padding-inline: 10px; }
.center:hover, .pager button:hover { background: #34586c; }
.center svg { width: 13px; height: 13px; }
</style>
