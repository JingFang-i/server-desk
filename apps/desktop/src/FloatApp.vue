<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AlertOutline, ArrowBackOutline, CheckmarkOutline, ChevronForwardOutline,
  OpenOutline, PulseOutline, TimeOutline,
} from "@vicons/ionicons5";
import PelicanRide, { type PelicanTask } from "./components/PelicanRide.vue";
import PelicanHead from "./components/PelicanHead.vue";
import { useFloatPreferences } from "./floatPreferences";
import bellUrl from "./assets/bicycle-bell.wav";
import { callOutcome } from "./api/callOutcome";
import { api } from "./api";
import pelicanCallUrl from "./assets/pelican-call.wav";
import { activityLabel, sizeLabel, toolLabel, useActivityStore, type ActivityItem } from "./stores/activity";

const activity = useActivityStore();
const { preferences } = useFloatPreferences();
const preferenceError = ref(false);
const connected = ref(0);
const unlocked = ref(false);
const historyOpen = ref(false);
const historyButton = ref<HTMLButtonElement | null>(null);
const backButton = ref<HTMLButtonElement | null>(null);
const pelicanAudio = ref<HTMLAudioElement | null>(null);
const vocalizing = ref(false);

const bellAudio = ref<HTMLAudioElement | null>(null);
const parked = ref(false);
const compact = ref(false);
const visible = ref(true);
const hover = ref(false);
let lastInteraction = Date.now();
function touch() { lastInteraction = Date.now(); }
function enter() {
  hover.value = true;
  touch();
  if (compact.value) void setParking("expand");
}
function leave() { hover.value = false; touch(); }
const changingSize = ref(false);
const selectedId = ref<string | null>(null);
const seenFailures = ref(new Set<string>());
const now = ref(Date.now());
const deadlines = ref<number[]>([]);
const pending = computed(() => deadlines.value.filter(time => time > now.value));
const approvals = computed(() => pending.value.length);
const seconds = computed(() => approvals.value ? Math.ceil((Math.min(...pending.value) - now.value) / 1000) : 0);
const answering = computed(() => approvals.value > 0);
const riding = computed(() => !answering.value && activity.runningCount > 0);
const recent = computed(() => activity.entries);
const failures = computed(() => recent.value.filter(item => item.ok === false && !seenFailures.value.has(item.id)));
const active = computed(() => activity.entries.find(item => item.running));
const busy = computed(() => riding.value && activity.runningCount > 1);
const urgent = computed(() => answering.value && seconds.value <= 20);
// 审批和在途任务优先。新结果短暂停留后再提醒未读异常，避免失败遮住后续重试结果。
const current = computed(() => {
  if (answering.value) return null;
  if (active.value) return active.value;
  const last = recent.value[0];
  if (last && last.ok !== false && (last.manual || !failures.value.length)
    && now.value - Date.parse(last.ts) < 5000) return last;
  return failures.value[0] ?? null;
});

function tone(item: ActivityItem) {
  if (item.running) return "running";
  if (item.cancelled) return "default";
  return callOutcome(item.status)?.type ?? (item.ok ? "success" : "error");
}

const task = computed<PelicanTask>(() => {
  if (!unlocked.value) return "locked";
  if (answering.value) return "idle";
  const item = current.value;
  if (!item || item.cancelled) return connected.value ? "connected" : "idle";
  if (!item.running) return item.ok ? "success" : "failure";
  switch (item.tool.replace(/^mcp_/, "")) {
    case "ssh_connect": case "ssh_disconnect": case "ssh_test": return "connect";
    case "ssh_exec": case "exec_command": case "exec_batch": return "terminal";
    case "sftp_upload": case "upload_file": case "write_file": case "append_file": return "upload";
    case "sftp_download": case "download_file": case "read_file": return "download";
    default: return "observe";
  }
});

const signal = computed(() => {
  if (answering.value) return urgent.value ? "error" : "warning";
  return current.value ? tone(current.value) : connected.value ? "success" : "idle";
});

const parkingCount = computed(() => approvals.value || failures.value.length || activity.runningCount);
const parkingLabel = computed(() => {
  if (answering.value) return `${approvals.value} 条待审批`;
  if (failures.value.length) return `${failures.value.length} 条未读异常`;
  return riding.value ? `${activity.runningCount} 项执行中` : "";
});

function countLabel(n: number) { return n > 99 ? "99+" : String(n); }
const nodding = ref(false);
const ringing = ref(false);
let nodTimer: number | undefined;
let moveTimer: number | undefined;
let preferenceTimer: number | undefined;
const unlisteners: UnlistenFn[] = [];
let disposed = false;
let approvalVersion = 0;
let timer: number | undefined;

watch(() => recent.value.find(item => item.ok === true), (done) => {
  if (!done) return;
  // 重新连接或测试通过后不再用旧错误覆盖当前连接状态。命令和传输仍需单独查看失败结果。
  if (done.manual && (done.tool === "ssh_connect" || done.tool === "ssh_test")) {
    for (const item of failures.value) {
      if (item.tool === done.tool && item.serverId === done.serverId) seenFailures.value.add(item.id);
    }
  }
  nodding.value = true;
  window.clearTimeout(nodTimer);
  nodTimer = window.setTimeout(() => { nodding.value = false; }, 650);
});
watch(() => activity.entries.map(item => item.id), ids => {
  for (const id of seenFailures.value) if (!ids.includes(id)) seenFailures.value.delete(id);
});

// 只读连接池，不建立 SSH 连接。锁定、卸载或新请求到来时作废旧结果。
let connectionVersion = 0;
async function refreshConnections() {
  if (!unlocked.value || !visible.value) return;
  const version = ++connectionVersion;
  const rows = await api.sshStatus().catch(() => null);
  if (version === connectionVersion && rows) {
    connected.value = rows.filter(row => row.status === "connected").length;
  }
}
watch(unlocked, ready => { if (ready) void refreshConnections(); });
watch(() => activity.runningCount, (count, before) => {
  if (count < before) void refreshConnections();
});

async function setParking(mode: "auto" | "park" | "restore" | "compact" | "expand") {
  if (changingSize.value || (parked.value && mode !== "restore")) return;
  window.clearTimeout(moveTimer);
  changingSize.value = true;
  try {
    const small = await api.floatParking(mode);
    compact.value = small && mode === "compact";
    parked.value = small && !compact.value;
    if (small) historyOpen.value = false;
    touch();
  } catch {
    // 窗口系统不支持定位时，保留完整骑行与历史界面。
  } finally {
    changingSize.value = false;
  }
}

// 手动靠边停车保持原有行为，自动收起仅改变尺寸。
const keepExpanded = computed(() => !preferences.value.autoCompact || hover.value || historyOpen.value ||
  answering.value || riding.value || !!failures.value.length || vocalizing.value || ringing.value);
watch([compact, keepExpanded, changingSize, visible], () => {
  touch();
  if (visible.value && compact.value && keepExpanded.value && !changingSize.value) void setParking("expand");
});
function moved() {
  touch();
  if (compact.value || parked.value || changingSize.value || historyOpen.value) return;
  window.clearTimeout(moveTimer);
  moveTimer = window.setTimeout(() => { void setParking("auto"); }, 350);
}

async function toggleHistory() {
  window.clearTimeout(moveTimer);
  historyOpen.value = !historyOpen.value;
  selectedId.value = null;
  await nextTick();
  (historyOpen.value ? backButton.value : historyButton.value)?.focus();
}

async function showEntry(item: ActivityItem) {
  window.clearTimeout(moveTimer);
  selectedId.value = selectedId.value === item.id && historyOpen.value ? null : item.id;
  historyOpen.value = true;
  if (item.ok === false) seenFailures.value.add(item.id);
  await nextTick();
  const row = document.getElementById("activity-" + item.id);
  row?.scrollIntoView({ block: "nearest" });
  row?.querySelector("summary")?.focus({ preventScroll: true });
}

function playBell() {
  if (!bellAudio.value) return;
  bellAudio.value.currentTime = 0;
  void bellAudio.value.play().catch(() => { ringing.value = false; });
}

const operation = computed(() => {
  const item = current.value;
  if (!item) return "";
  if (item.running && item.total) return Math.min(100, Math.floor((item.bytes ?? 0) / item.total * 100)) + "%";
  if (item.bytes !== undefined) return sizeLabel(item.bytes);
  const elapsed = Math.max(0, Math.floor((now.value - Date.parse(item.ts)) / 1000));
  if (item.manual && !busy.value) {
    if (item.running && elapsed) return `已用 ${elapsed} 秒`;
    if (!item.cancelled && item.status !== "timeout" && item.status !== "unknown") {
      return item.tool.startsWith("sftp_") ? "SFTP" : "SSH";
    }
  }
  return toolLabel(item);
});

const manualLabels: Record<string, { running: string; success: string; failed: string }> = {
  ssh_connect: { running: "正在连接", success: "已连接", failed: "连接失败" },
  ssh_disconnect: { running: "正在断开", success: "已断开", failed: "断开失败" },
  ssh_test: { running: "正在测试", success: "测试通过", failed: "测试失败" },
  ssh_exec: { running: "命令执行中", success: "命令已完成", failed: "命令未成功" },
  sftp_upload: { running: "正在上传", success: "上传完成", failed: "上传失败" },
  sftp_download: { running: "正在下载", success: "下载完成", failed: "下载失败" },
};

const statusLabel = computed(() => {
  if (answering.value) return `${countLabel(approvals.value)} 条待审批`;
  if (busy.value) return `${countLabel(activity.runningCount)} 项执行中`;
  const item = current.value;
  if (item) {
    const labels = item.manual && manualLabels[item.tool];
    if (labels && !item.cancelled && item.status !== "timeout" && item.status !== "unknown") {
      return item.running ? labels.running : item.ok ? labels.success : labels.failed;
    }
    return activityLabel(item);
  }
  if (!unlocked.value) return "保险库已锁定";
  return connected.value ? `${countLabel(connected.value)} 台已连接` : "鹈鹕待命";
});

const actionLabel = computed(() => {
  if (answering.value) return "打开审批中心";
  if (current.value) return `${current.value.server || "全局"} · ${toolLabel(current.value)}`;
  if (connected.value) return "查看已连接服务器";
  return "打开 ServerDesk";
});

function openStatus() {
  if (answering.value) openApprovals();
  else if (current.value) void showEntry(current.value);
  else if (connected.value) void api.showMainWindow("connected").catch(() => {});
  else openApp();
}

function locateServer(item: ActivityItem) {
  if (!unlocked.value || !item.serverId) return;
  void api.showMainWindow("server:" + item.serverId).then(() => {
    if (unlocked.value && item.ok === false) seenFailures.value.add(item.id);
  }).catch(() => {});
}

function lockActivity() {
  unlocked.value = false;
  connectionVersion++;
  connected.value = 0;
  historyOpen.value = false;
  selectedId.value = null;
  seenFailures.value.clear();
  activity.clear();
}

async function refreshApprovals() {
  const version = ++approvalVersion;
  try {
    const pending = await api.approvalsPending();
    if (version === approvalVersion) {
      now.value = Date.now();
      deadlines.value = pending.map(item => Date.parse(item.expiresAt)).filter(Number.isFinite);
    }
  } catch {
    /* 主应用还没就绪 / 已退出：保持上一次的值 */
  }
}

function playPelicanCall() {
  const sound = pelicanAudio.value;
  if (!sound) return;
  sound.currentTime = 0;
  void sound.play().catch(() => { vocalizing.value = false; });
}

function openApp() {
  void api.showMainWindow().catch(() => {});
}

/** 打开主界面的审批中心 */
function openApprovals() {
  void api.showMainWindow("approvals").catch(() => {});
}

/** 隐藏整个悬浮窗（持久化）：托盘或设置页开关可再打开 */
function hideFloat() {
  void api.setFloatEnabled(false).catch(() => {});
}

function openMenu() {
  void api.floatContextMenu().catch(() => {});
}

// 锁定时立即清空记录。收到解锁提示后，先用不刷新空闲时间的状态查询核对。
let vaultVersion = 0;
async function refreshVault() {
  const version = ++vaultVersion;
  const status = await api.vaultStatus().catch(() => null);
  if (disposed || version !== vaultVersion) return;
  if (status?.unlocked) unlocked.value = true;
  else if (unlocked.value) lockActivity();
}

let visibilityRevision = 0;
async function syncWindow() {
  touch();
  now.value = Date.now();
  await refreshVault();
  if (disposed || !visible.value) return;
  void refreshApprovals();
  void refreshConnections();
}
onMounted(() => {
  void activity.init(() => unlocked.value).catch(() => {});
  void Promise.allSettled([
    getCurrentWindow().onMoved(moved),
    listen<boolean>("float-enabled", ({ payload }) => {
      visibilityRevision++;
      visible.value = payload;
      if (payload) void syncWindow();
      else leave();
    }),
    listen("float-preferences-error", () => {
      preferenceError.value = true;
      window.clearTimeout(preferenceTimer);
      preferenceTimer = window.setTimeout(() => { preferenceError.value = false; }, 3000);
    }),
    listen("approvals-updated", refreshApprovals),
    listen("vault-unlocked", refreshVault),
    listen("vault-locked", () => {
      vaultVersion++;
      lockActivity();
    }),
    listen<string>("float-menu", async ({ payload }) => {
      switch (payload) {
        case "open-main":
          openApp();
          break;
        case "hide":
          hideFloat();
          break;
        case "park":
          await setParking("park");
          break;
        case "history":
          if (compact.value) await setParking("expand");
          if (parked.value) await setParking("restore");
          if (parked.value) break;
          if (!historyOpen.value) void toggleHistory();
          break;
      }
    }),
  ]).then((results) => {
    for (const result of results) {
      if (result.status !== "fulfilled") continue;
      if (disposed) result.value();
      else unlisteners.push(result.value);
    }
    if (!disposed) {
      const version = visibilityRevision;
      void api.getFloatEnabled().then(enabled => {
        if (version === visibilityRevision) visible.value = enabled !== false;
      }).catch(() => {}).finally(() => { if (!disposed && visible.value) void syncWindow(); });
    }
  });
});

watch(visible, shown => {
  window.clearInterval(timer);
  if (!shown) return;
  let ticks = 0;
  timer = window.setInterval(() => {
    now.value = Date.now();
    ticks++;
    if (!compact.value && !parked.value && !keepExpanded.value && now.value - lastInteraction >= 30000) {
      void setParking("compact");
    }
    if (ticks % 10 === 0) {
      void refreshApprovals();
      void refreshVault();
    }
    if (ticks % 15 === 0) void refreshConnections();
  }, 1000);
}, { immediate: true });

onUnmounted(() => {
  disposed = true;
  approvalVersion++;
  connectionVersion++;
  vaultVersion++;
  window.clearInterval(timer);
  window.clearTimeout(preferenceTimer);
  window.clearTimeout(moveTimer);
  window.clearTimeout(nodTimer);
  unlisteners.forEach((stop) => stop());
});
</script>

<template>
  <div class="float-root" :data-tone="signal" :data-task="task"
    :style="{ '--opacity': preferences.opacity / 100 }"
    :class="{ 'is-running': riding, 'is-busy': busy, 'is-parked': parked || compact, 'is-compact': compact, 'is-urgent': urgent, 'is-answering': answering }"
    @mouseenter="enter" @mouseleave="leave" @focusin="touch" @pointerdown="touch"
    @contextmenu.prevent.stop="openMenu"
  >
    <audio ref="pelicanAudio" :src="pelicanCallUrl" preload="auto" hidden
      @playing="vocalizing = true" @ended="vocalizing = false" @pause="vocalizing = false" />
    <audio ref="bellAudio" :src="bellUrl" preload="auto" hidden
      @playing="ringing = true" @ended="ringing = false" @pause="ringing = false" />

    <button v-if="parked || compact" class="parking-tab" type="button" :aria-label="parkingLabel + ' 展开鹈鹕悬浮窗'"
      :title="parkingLabel || '展开鹈鹕悬浮窗'" @click="setParking(compact ? 'expand' : 'restore')">
      <svg viewBox="-16 -22 70 52" width="46" aria-hidden="true">
        <path d="M-13 30 Q-10 22 -9 10 L7 12 Q7 24 0 31" fill="#ffefd1" stroke="#283b40" stroke-width="2" />
        <path d="M-9 16 Q-2 20 5 16 L3 22 Q-2 23 -10 21Z" fill="#d6664f" />
        <PelicanHead :resting="!answering && !riding" :task="answering ? 'idle' : task" />
      </svg>
      <span v-if="parkingCount" class="parking-count" :class="{ alert: !answering && failures.length }">
        {{ !answering && failures.length ? "!" : "" }}{{ countLabel(parkingCount) }}
      </span>
    </button>

    <section v-else-if="historyOpen" class="history" aria-label="近期活动" @keydown.esc.stop="toggleHistory">
      <header data-tauri-drag-region>
        <button ref="backButton" type="button" class="icon-button" title="返回" aria-label="返回" @click="toggleHistory">
          <ArrowBackOutline />
        </button>
        <strong>近期活动</strong>
        <button v-if="answering" type="button" class="history-approval" @click="openApprovals">
          {{ countLabel(approvals) }} 条待审批
        </button>
        <span v-else class="history-total">{{ recent.length }} 条</span>
      </header>
      <div v-if="!recent.length" class="history-empty">
        <TimeOutline />
        <span>{{ unlocked ? "暂无活动" : "解锁后可查看新活动" }}</span>
      </div>
      <div v-else class="history-list">
        <details v-for="item in recent" :key="item.id" :id="'activity-' + item.id"
          :open="selectedId === item.id" :data-tone="tone(item)">
          <summary :title="`${item.server || '全局'} · ${item.tool}`" @click.prevent="showEntry(item)">
            <ChevronForwardOutline class="disclosure" />
            <span class="history-name">{{ toolLabel(item) }}<small v-if="selectedId !== item.id">{{ item.manual ? "手动" : "AI" }} · {{ item.server || "全局" }}</small></span>
            <span class="history-state">{{ activityLabel(item) }}</span>
          </summary>
          <div class="history-detail">
            <button v-if="item.serverId" class="server-link" type="button"
              :title="'定位服务器 · ' + item.server" @click="locateServer(item)">
              <span>{{ item.server }}</span><OpenOutline />
            </button>
            <span v-else>{{ item.server || "全局" }}</span>
            <button class="server-link" type="button" @click="api.showMainWindow('task:' + item.id)">
              查看本次任务 <ChevronForwardOutline />
            </button>
            <div class="history-meta">
              <time :datetime="item.ts">{{ new Date(item.ts).toLocaleTimeString("zh-CN", { hour12: false }) }}</time>
              <code>{{ item.manual ? "手动操作" : item.tool }}</code>
            </div>
            <pre v-if="!item.manual" tabindex="0">{{ item.detail || "无调用详情" }}</pre>
            <span v-else-if="item.bytes !== undefined">传输大小 {{ sizeLabel(item.bytes) }}</span>
          </div>
        </details>
      </div>
    </section>

    <div v-else class="rider" data-tauri-drag-region>
      <div class="scene" data-tauri-drag-region title="拖动可移动位置，右键打开菜单">
        <PelicanRide :task="task" :riding="riding" :busy="busy" :answering="answering" :urgent="urgent"
          :nodding="nodding" :vocalizing="vocalizing" :ringing="ringing" />
        <button ref="historyButton" type="button" class="icon-button history-open"
          title="近期活动" aria-label="近期活动" @click="toggleHistory">
          <TimeOutline />
        </button>
        <button v-if="answering" type="button" class="badge" :aria-label="`${approvals} 条待审批，打开审批中心`"
          title="打开审批中心" @click="openApprovals">
          {{ countLabel(approvals) }}
        </button>
        <button v-else type="button" class="icon-button park-button" title="靠边停车" aria-label="靠边停车" @click="setParking('park')">
          <svg viewBox="0 0 20 20" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="m3 5 5 5-5 5m6-10 5 5-5 5m8-12v14" />
          </svg>
        </button>
        <button v-if="failures.length && !answering" type="button" class="receipt"
          :title="toolLabel(failures[0]) + ' · ' + activityLabel(failures[0])"
          :aria-label="'查看失败回执，共 ' + failures.length + ' 条'" @click="showEntry(failures[0])">
          <AlertOutline />{{ countLabel(failures.length) }}
        </button>
        <button type="button" class="pelican-call" aria-label="让鹈鹕叫一声" title="点击听鹈鹕叫声" @click="playPelicanCall" />
        <button type="button" class="cargo-hit"
          :title="current?.serverId ? '定位服务器 · ' + current.server : actionLabel"
          :aria-label="current?.serverId ? '定位服务器 · ' + current.server : actionLabel"
          @click="current?.serverId ? locateServer(current) : openStatus()" />
        <button type="button" class="bell-hit" aria-label="拨动车铃" title="拨动车铃" @click="playBell" />
      </div>
      <div class="road">
        <button type="button" class="status-button" :class="{ 'road-approval': answering, 'long-label': statusLabel.length > 6 }"
          :title="actionLabel" :aria-label="statusLabel + '，' + actionLabel" @click="openStatus">
          <span class="status-title" role="status"><i />{{ statusLabel }}</span>
          <span class="status-detail">
            <template v-if="answering">
              <span class="countdown">剩余 {{ seconds }} 秒</span>
              <strong>去审批</strong>
            </template>
            <template v-else-if="current">
              <span class="server">{{ current.server || "全局" }}</span>
              <span class="tool">{{ operation }}</span>
            </template>
            <template v-else>{{ actionLabel }}</template>
            <component :is="current || answering ? ChevronForwardOutline : OpenOutline" />
          </span>
          <span v-if="answering" class="deadline" :style="{ width: Math.min(100, seconds / 120 * 100) + '%' }" />
        </button>
        <div v-if="recent.length" class="tracks" role="group" aria-label="最近五次活动">
          <button v-for="item in recent.slice(0, 5)" :key="item.id" type="button" :data-tone="tone(item)"
            :title="`${item.server || '全局'} · ${toolLabel(item)} · ${activityLabel(item)}`"
            :aria-label="`查看 ${item.server || '全局'} 的 ${item.tool} 记录，${activityLabel(item)}`" @click="showEntry(item)">
            <component :is="item.running ? PulseOutline : item.ok ? CheckmarkOutline : item.cancelled ? TimeOutline : AlertOutline" />
          </button>
        </div>
      </div>
    </div>
    <span v-if="preferenceError" class="save-error" role="alert">{{ parked ? "失败" : "显示设置未保存，请重试" }}</span>
  </div>
</template>

<style scoped>
.float-root {
  --signal: #9acfff;
  position: relative;
  opacity: var(--opacity);
  transition: opacity .16s ease;
  height: 100%;
  padding: 2px;
  font: 12px/1.35 var(--sans);
  color: var(--text);
}
.float-root:hover, .float-root:has(:focus-visible) { opacity: 1; }
.save-error {
  position: absolute; bottom: 8px; inset-inline: 5px; text-align: center;
  background: #772b39; padding: 5px; border-radius: 8px; color: white; pointer-events: none;
}
[data-tone="running"] { --signal: #83caff; }
[data-tone="success"] { --signal: #62e5b7; }
[data-tone="warning"] { --signal: #ffd083; }
[data-tone="error"], .parking-count.alert { --signal: #ff9399; }
[data-tone="default"] { --signal: #c3cfe2; }
button {
  display: flex; align-items: center; justify-content: center; padding: 0;
  border: none; background: transparent; color: inherit; cursor: pointer;
}
button > svg, .history svg { flex: none; width: 16px; height: 16px; }
button:focus-visible, summary:focus-visible { outline-color: white; }
.rider, .history, .parking-tab {
  position: relative; width: 100%; height: 100%; overflow: hidden; isolation: isolate;
  border: 1px solid #506381; border-radius: 17px; background: #101d30;
  box-shadow: 0 1px 2px #060f2066;
}
.rider, .history { display: flex; flex-direction: column; }
.rider { cursor: grab; }
.scene { flex: 1; min-height: 0; position: relative; overflow: hidden; }
.scene:active { cursor: grabbing; }
.scene button { position: absolute; border-radius: 50%; }
.icon-button, .badge, .receipt {
  width: 24px; height: 24px; border-radius: 50%; color: #f1f6ff;
  background: #08172ebf; border: 1px solid #c4e5ff42;
}
.icon-button:hover { background: #26456d; border-color: #baddff; }
.history-open { top: 6px; left: 6px; }
.park-button, .badge { top: 6px; right: 6px; }
.scene .badge, .scene .receipt {
  width: auto; min-width: 24px; padding: 0 4px; border-radius: 12px; background: #a72943;
  color: #fff; border-color: #ffc2b6; font-weight: 700; font-variant-numeric: tabular-nums;
}
.scene .receipt { left: 6px; top: 34px; height: 21px; padding: 0 6px 0 2px; }
.receipt > svg { width: 13px; height: 13px; }
.badge:hover, .receipt:hover { background: #ca3653; }
.pelican-call { left: 30%; top: 3%; width: 51%; height: 52%; }
.scene .cargo-hit { left: 20%; top: 24%; width: 15%; height: 28%; border-radius: 6px; }
.cargo-hit:hover { box-shadow: 0 0 0 1.5px #c3ecff; background: #ffffff14; }
.bell-hit { left: 61%; top: 30%; width: 12%; height: 24%; }
.bell-hit:hover { box-shadow: inset 0 0 0 2px #ffe393b3; }

/* 两行状态始终固定，车辙只占第一行的右侧。 */
.road { position: relative; height: 52px; flex: none; border-top: 1px solid #455e7b; }
.status-button {
  flex-direction: column; align-items: stretch; width: 100%; height: 100%; gap: 3px; padding: 0 11px;
  background: linear-gradient(120deg, #1a2d47, #101c30); text-align: left;
}
.status-button:hover { background: #233a56; }
.status-title, .status-detail { display: flex; align-items: center; gap: 6px; }
.status-title { color: var(--signal); font-size: 13px; font-weight: 650; }
.long-label .status-title { font-size: 12px; gap: 4px; }
.status-title i { width: 7px; height: 7px; border-radius: 50%; background: currentColor; box-shadow: 0 0 8px currentColor; }
.status-detail { min-width: 0; color: #d6e1f0; font-size: 12px; }
.status-detail > svg { width: 13px; height: 13px; margin-left: auto; flex: none; color: var(--muted); }
.status-button:hover svg { color: white; }
.server, .tool { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.tool { flex: none; max-width: 49%; color: #a5bad4; }
.tool::before { content: "·"; margin-right: 6px; }
.countdown { font-variant-numeric: tabular-nums; margin-right: auto; }
.road-approval { background: #302737; }
.road-approval:hover { background: #433348; }
.road-approval strong, .road-approval svg { margin-left: 0; color: var(--signal); }
.deadline { position: absolute; top: -1px; left: 0; height: 2px; background: var(--signal); }
.tracks { position: absolute; top: 4px; right: 7px; display: flex; }
.tracks button { width: 18px; height: 21px; border-radius: 5px; color: var(--signal); }
.tracks button:hover { background: #ffffff26; }
.tracks svg { width: 15px; height: 15px; background: #f2f8ff0d; border-radius: 4px; }
.tracks :deep(path) { stroke-width: 45px; }

.history { background: var(--sidebar); }
.history header {
  flex: none; height: 34px; padding: 0 8px 0 5px; display: flex; align-items: center; gap: 6px;
  border-bottom: 1px solid var(--line); background: var(--surface-raised); cursor: grab;
}
.history header strong { pointer-events: none; }
.history header .icon-button { background: transparent; border: 0; }
.history header .icon-button:hover { background: var(--accent-soft); }
.history-total, .history-approval { margin-left: auto; font-size: 11px; }
.history-total { color: var(--muted); pointer-events: none; }
.history-approval { border-radius: 6px; color: var(--signal); padding: 4px 6px; background: #ffffff0a; }
.history-approval:hover { background: #ffffff22; }
.history-list { overflow: auto; overscroll-behavior: contain; }
.history-list details { border-bottom: 1px solid var(--line-soft); }
.history-list summary {
  display: flex; align-items: center; min-height: 39px; gap: 4px; padding: 4px 9px 4px 5px; cursor: pointer;
}
.history-list summary::-webkit-details-marker { display: none; }
.history-list details[open] summary { min-height: 26px; padding-bottom: 0; }
.history-list summary:hover, details[open] { background: var(--surface-raised); }
.history-list .disclosure { width: 12px; color: var(--muted); }
details[open] .disclosure { transform: rotate(90deg); }
.history-name, .history-name small {
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0;
}
.history-name small { display: block; color: var(--muted); font-size: 11px; }
.history-state { flex: none; margin-left: auto; color: var(--signal); font-size: 11px; }
.history-detail { padding: 0 9px 8px; overflow-wrap: anywhere; color: var(--emphasis); font-size: 11px; }
.history-detail > span { display: block; padding-left: 12px; }
.server-link { margin-left: 12px; max-width: calc(100% - 12px); gap: 5px; color: var(--accent); text-align: left; }
.server-link:hover { text-decoration: underline; }
.server-link > svg { width: 12px; height: 12px; }
.history-meta { display: flex; gap: 6px; color: var(--muted); margin: 2px 0 4px; font-size: 10px; }
.history-list pre {
  margin: 0; padding: 6px; max-height: 58px; overflow: auto; white-space: pre-wrap;
  overflow-wrap: anywhere; color: var(--text); background: var(--canvas); border-radius: 5px; font-size: 11px;
}
.history-empty { flex: 1; display: grid; place-content: center; justify-items: center; gap: 7px; color: var(--muted); }
.history-empty svg { width: 24px; height: 24px; }

.float-root.is-parked { padding: 0; }
.parking-tab { border-radius: 13px; border-color: #6d95be; background: linear-gradient(152deg, #355687, #111f35); }
.is-compact .parking-tab { background: transparent; border: none; box-shadow: none; }
.is-compact .parking-tab svg { filter: drop-shadow(0 2px 2px #0b192594); align-self: center; }
.parking-tab:hover { border-color: var(--accent); }
.parking-tab svg { width: 46px; height: 36px; align-self: flex-end; }
.parking-count {
  position: absolute; top: 2px; right: 3px; padding: 0 4px; min-width: 16px; background: var(--signal);
  color: #101e33; font: 700 10px/15px var(--sans); border-radius: 8px; font-variant-numeric: tabular-nums;
}
@media (prefers-reduced-motion: reduce) {
  .float-root, .float-root :deep(*) { animation: none !important; transition: none !important; }
}
</style>
