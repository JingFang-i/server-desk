<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AlertOutline, ArrowBackOutline, CheckmarkOutline, ChevronForwardOutline, CloseOutline,
  OpenOutline, PulseOutline, TimeOutline,
} from "@vicons/ionicons5";
import PelicanRide, { type PelicanTask } from "./components/PelicanRide.vue";
import PelicanPet from "./components/PelicanPet.vue";
import PelicanApprovals from "./components/PelicanApprovals.vue";
import { usePelicanLayout } from "./pelicanLayout";
import { useFloatPreferences } from "./floatPreferences";
import bellUrl from "./assets/bicycle-bell.wav";
import { callOutcome } from "./api/callOutcome";
import { api, type FloatLayout } from "./api";
import pelicanCallUrl from "./assets/pelican-call.wav";
import { activityLabel, sizeLabel, toolLabel, useActivityStore, type ActivityItem } from "./stores/activity";

const activity = useActivityStore();
const { preferences } = useFloatPreferences();
const preferenceError = ref(false);
const connected = ref(0);
const interrupted = ref(0);
const interruptedIds = ref<string[]>([]);
const dismissedInterruptedIds = ref(new Set<string>());
const unreadInterrupted = computed(() =>
  interruptedIds.value.filter(id => !dismissedInterruptedIds.value.has(id)).length,
);
const unlocked = ref(false);
const verifying = ref(false);
const historyOpen = ref(false);
const approvalListOpen = ref(false);
const quietIds = ref(new Set<string>());
let checkOnOpen = false;
const historyButton = ref<HTMLButtonElement | null>(null);
const backButton = ref<HTMLButtonElement | null>(null);
// 部分 Linux AppImage 在创建隐藏的 audio 元素时就会退出 WebKit 子进程。
// 不让悬浮窗的首次绘制依赖 GStreamer，点击时才调用原生播放器。
const nativePetAudio = /Linux|X11/i.test(navigator.platform);
const pelicanAudio = ref<HTMLAudioElement | null>(null);
const vocalizing = ref(false);

const bellAudio = ref<HTMLAudioElement | null>(null);
const parked = ref(false);
const compact = ref(false);
// 总开关独立于面板可见性。收起到托盘后仍要更新任务与审批状态。
const enabled = ref(false);
const classic = computed(() => preferences.value.mode === "classic");
const panelOpen = ref(false);
const panel = computed(() => !classic.value && panelOpen.value);
const pet = computed(() => preferences.value.mode === "pet" && !panelOpen.value);
const showDetails = computed(() => enabled.value && (classic.value || panel.value));
const petNear = ref(false);
let layoutRevision = 0;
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
// 常驻状态只保留编号和期限。脱敏摘要随审批面板挂载、卸载。
const deadlines = ref<{ id: string; at: number }[]>([]);
const pending = computed(() => deadlines.value.filter(item => item.at > now.value));
const approvals = computed(() => pending.value.length);
const seconds = computed(() => approvals.value ? Math.ceil((Math.min(...pending.value.map(item => item.at)) - now.value) / 1000) : 0);
const answering = computed(() => approvals.value > 0);
watch(answering, waiting => {
  if (!waiting) {
    approvalListOpen.value = false;
    quietIds.value.clear();
  }
});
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
  if (unreadInterrupted.value) return null;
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
  if (!item && unreadInterrupted.value) return "interrupted";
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
  if (task.value === "interrupted") return "error";
  return current.value ? tone(current.value) : connected.value ? "success" : "idle";
});

const parkingCount = computed(() => approvals.value || unreadInterrupted.value || failures.value.length || activity.runningCount);
const parkingLabel = computed(() => {
  if (answering.value) return `${approvals.value} 条待审批`;
  if (unreadInterrupted.value) return `${unreadInterrupted.value} 台连接中断`;
  if (failures.value.length) return `${failures.value.length} 条未读异常`;
  return riding.value ? `${activity.runningCount} 项执行中` : "";
});
const isStorm = computed(() => !answering.value && (task.value === "failure" || task.value === "interrupted"));
function dismissStormAlert() {
  for (const item of failures.value) seenFailures.value.add(item.id);
  for (const id of interruptedIds.value) dismissedInterruptedIds.value.add(id);
  weatherUntil.value = 0;
}

// 原生托盘仅接收枚举和数量，不传主机名、命令、路径或历史内容。
// 断线数以原生连接池为准，避免迟到的窗口回执覆盖刚恢复的连接。
const mood = computed(() => answering.value ? (urgent.value ? "urgent" : "approval")
  : task.value === "interrupted" ? "idle" : task.value);
const moodCount = computed(() => {
  if (answering.value) return approvals.value;
  if (!unlocked.value) return 0;
  if (riding.value) return activity.runningCount;
  if (task.value === "failure") return failures.value.length;
  return task.value === "connected" ? connected.value : 0;
});

// 每个新结果只演一次。失败和断线的未读标记会留下，天气会自行散去。
const weatherUntil = ref(0);
const greetingUntil = ref(0);
const greeting = computed(() => now.value < greetingUntil.value);
const weather = computed(() => now.value < weatherUntil.value && !answering.value && !riding.value);
watch([task, () => current.value?.id, connected], ([job, id, count], [last, previous, oldCount]) => {
  // 回执退场后回到已有连接时，不重播「刚连接」的信号。
  if (job === "connected") {
    weatherUntil.value = count > oldCount ? Date.now() + 5400 : 0;
  } else if (job !== last || id !== previous) {
    weatherUntil.value = ["success", "failure", "interrupted", "locked"].includes(job) ? Date.now() + 5400 : 0;
  }
});
const performanceOpen = computed(() => riding.value || (weather.value &&
  ["success", "failure", "interrupted"].includes(task.value)));
const canSpeak = computed(() => enabled.value && !verifying.value && unlocked.value && answering.value
  && !compact.value && !parked.value && !historyOpen.value && (classic.value || pet.value || panel.value));
const notice = computed(() => canSpeak.value && !panel.value && pending.value.some(it => !quietIds.value.has(it.id)));
const desired = computed<FloatLayout>(() => {
  if (canSpeak.value && approvalListOpen.value) return "review";
  if (notice.value) return "notice";
  if (!panel.value && !compact.value && !parked.value && !verifying.value &&
    (historyOpen.value || (pet.value ? riding.value : performanceOpen.value))) return "scene";
  return "home";
});
const { frame, openingBubble } = usePelicanLayout(computed(() => enabled.value && (classic.value || pet.value || panel.value)
  ? { layout: desired.value, mode: preferences.value.mode, panel: panel.value } : null), failed => {
  if (failed.layout === "review") {
    approvalListOpen.value = false;
    void api.showMainWindow("approvals").catch(() => {});
  }
});
const speaking = computed(() => frame.value === "notice" || frame.value === "review");
// 原生窗口扩展成功后再铺开港口，缩放延迟或失败时仍能在小窗里看到整辆车。
const smallBike = computed(() => !panel.value && frame.value !== "scene");

function quietNotice() {
  approvalListOpen.value = false;
  quietIds.value = new Set(pending.value.map(it => it.id));
}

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

// 串行提交，密集传输时合并为最新状态，避免旧请求覆盖锁定和审批状态。
let publishing = false;
let publishAgain = false;
let publishFailed = false;
async function publishStatus() {
  if (publishing) {
    publishAgain = true;
    return;
  }
  publishing = true;
  do {
    publishAgain = false;
    if (!enabled.value || verifying.value || disposed) break;
    try {
      await api.setPelicanStatus(mood.value, moodCount.value);
      publishFailed = false;
    } catch {
      // 保留重发意图，不缓存过期的图标。下一次轮询重发届时的状态。
      publishFailed = true;
    }
  } while (publishAgain);
  publishing = false;
}
watch([enabled, mood, moodCount, verifying], publishStatus, { flush: "post" });

function nod() {
  nodding.value = true;
  window.clearTimeout(nodTimer);
  nodTimer = window.setTimeout(() => { nodding.value = false; }, 650);
}

watch(() => recent.value.find(item => item.ok === true), (done) => {
  if (!done) return;
  // 重新连接或测试通过后不再用旧错误覆盖当前连接状态。命令和传输仍需单独查看失败结果。
  if (done.manual && (done.tool === "ssh_connect" || done.tool === "ssh_test")) {
    for (const item of failures.value) {
      if (item.tool === done.tool && item.serverId === done.serverId) seenFailures.value.add(item.id);
    }
  }
  nod();
});
watch(() => activity.entries.map(item => item.id), ids => {
  for (const id of seenFailures.value) if (!ids.includes(id)) seenFailures.value.delete(id);
});

// 只读连接池，不建立 SSH 连接。锁定、卸载或新请求到来时作废旧结果。
let connectionVersion = 0;
async function refreshConnections() {
  if (!unlocked.value || !enabled.value) return;
  const version = ++connectionVersion;
  const rows = await api.sshStatus().catch(() => null);
  if (version === connectionVersion && rows) {
    connected.value = rows.filter(row => row.status === "connected").length;
    const ids = rows.filter(row => row.status === "interrupted").map(row => row.serverId);
    interruptedIds.value = ids;
    interrupted.value = ids.length;
    for (const id of dismissedInterruptedIds.value) {
      if (!ids.includes(id)) dismissedInterruptedIds.value.delete(id);
    }
  }
}
watch(unlocked, ready => { if (ready) void refreshConnections(); });
watch(() => activity.runningCount, (count, before) => {
  if (count < before) void refreshConnections();
});

async function setParking(mode: "auto" | "park" | "restore" | "compact" | "expand") {
  if (!classic.value || !enabled.value || changingSize.value || (parked.value && mode !== "restore")) return;
  const revision = layoutRevision;
  window.clearTimeout(moveTimer);
  changingSize.value = true;
  try {
    const small = await api.floatParking(mode);
    if (revision !== layoutRevision) return;
    compact.value = small && mode === "compact";
    parked.value = small && !compact.value;
    if (small) historyOpen.value = approvalListOpen.value = false;
    touch();
  } catch {
    // 保留当前尺寸。收起失败后重新计算空闲时长，避免每秒发起一次窗口操作。
    if (revision === layoutRevision && mode === "compact") touch();
  } finally {
    changingSize.value = false;
  }
}

// 手动靠边停车保持原有行为，自动收起仅改变尺寸。
const keepExpanded = computed(() => !preferences.value.autoCompact || hover.value || historyOpen.value ||
  answering.value || riding.value || !!failures.value.length || vocalizing.value || ringing.value);
// 展开失败后等待下一次实际触发，不能监听 changingSize，否则 finally 会形成重试循环。
watch([compact, keepExpanded], () => {
  if (!classic.value) return;
  touch();
  if (compact.value && keepExpanded.value) void setParking("expand");
});
function moved() {
  if (!classic.value || !enabled.value) return;
  touch();
  if (compact.value || parked.value || changingSize.value || historyOpen.value || answering.value || !frame.value) return;
  window.clearTimeout(moveTimer);
  moveTimer = window.setTimeout(() => { void setParking("auto"); }, 350);
}

function resetLayout() {
  layoutRevision++;
  window.clearTimeout(moveTimer);
  parked.value = false;
  compact.value = false;
  historyOpen.value = false;
  checkOnOpen = approvalListOpen.value = false;
  quietIds.value.clear();
  selectedId.value = null;
  pelicanAudio.value?.pause();
  bellAudio.value?.pause();
  vocalizing.value = ringing.value = false;
  leave();
}
watch(() => preferences.value.mode, mode => {
  resetLayout();
  if (mode !== "pet") petNear.value = false;
});
watch([enabled, panel, classic], ([on, open, full], [wasOn, wasOpen, wasFull]) => {
  if (!on) return;
  if (open && (!wasOpen || !wasOn)) checkOnOpen = true;
  if (open && !wasOpen && !riding.value && !answering.value) nod();
  if (!wasOn || (open && !wasOpen) || (full && !wasFull)) void syncWindow();
});

function dismissPanel() {
  void api.dismissFloatPanel().catch(() => {});
}

function handleEscape(event: KeyboardEvent) {
  if (event.key !== "Escape") return;
  if (panel.value) dismissPanel();
  else if (approvalListOpen.value) approvalListOpen.value = false;
  else if (notice.value) quietNotice();
  else if (classic.value && historyOpen.value) void toggleHistory();
}

async function toggleHistory() {
  window.clearTimeout(moveTimer);
  checkOnOpen = approvalListOpen.value = false;
  historyOpen.value = !historyOpen.value;
  selectedId.value = null;
  await nextTick();
  (historyOpen.value ? backButton.value : historyButton.value)?.focus();
}

async function showEntry(item: ActivityItem) {
  window.clearTimeout(moveTimer);
  checkOnOpen = approvalListOpen.value = false;
  selectedId.value = selectedId.value === item.id && historyOpen.value ? null : item.id;
  historyOpen.value = true;
  if (item.ok === false) seenFailures.value.add(item.id);
  await nextTick();
  const row = document.getElementById("activity-" + item.id);
  row?.scrollIntoView({ block: "nearest" });
  row?.querySelector("summary")?.focus({ preventScroll: true });
}

async function playNativePetSound(sound: "bell" | "call") {
  if (ringing.value || vocalizing.value) return;
  const animation = sound === "bell" ? ringing : vocalizing;
  const revision = layoutRevision;
  animation.value = true;
  try {
    await api.playPelicanSound(sound);
  } catch {
    // 缺少播放设备时仍可使用桌宠和审批气泡。
  } finally {
    if (revision === layoutRevision) animation.value = false;
  }
}

function playBell() {
  if (nativePetAudio) return void playNativePetSound("bell");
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
  if (unreadInterrupted.value) return `${countLabel(unreadInterrupted.value)} 台连接中断`;
  return connected.value ? `${countLabel(connected.value)} 台已连接` : "鹈鹕待命";
});

const actionLabel = computed(() => {
  if (answering.value) return unlocked.value ? "查看待审批" : "解锁后查看审批";
  if (current.value) return `${current.value.server || "全局"} · ${toolLabel(current.value)}`;
  if (unreadInterrupted.value) return "查看连接异常";
  if (connected.value) return "查看已连接服务器";
  return "打开 ServerDesk";
});

function openStatus() {
  if (answering.value) openApprovals();
  else if (current.value) void showEntry(current.value);
  else if (unreadInterrupted.value) void api.showMainWindow("interrupted").catch(() => {});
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
  verifying.value = false;
  connectionVersion++;
  connected.value = 0;
  interrupted.value = 0;
  interruptedIds.value = [];
  dismissedInterruptedIds.value.clear();
  historyOpen.value = false;
  checkOnOpen = approvalListOpen.value = false;
  selectedId.value = null;
  seenFailures.value.clear();
  activity.clear();
}

async function refreshApprovals() {
  if (!enabled.value) return;
  const version = ++approvalVersion;
  try {
    const pending = await api.approvalsPending();
    if (version === approvalVersion) {
      now.value = Date.now();
      deadlines.value = pending.map(item => ({ id: item.id, at: Date.parse(item.expiresAt) }))
        .filter(item => Number.isFinite(item.at));
      if (checkOnOpen && panel.value && !verifying.value) {
        checkOnOpen = false;
        approvalListOpen.value = unlocked.value && answering.value;
      }
    }
  } catch {
    // 后台仍保留倒计时，已失去最新队列时不能继续决定。
    if (version === approvalVersion) approvalListOpen.value = false;
  }
}

function playPelicanCall() {
  greetingUntil.value = Date.now() + 1800;
  if (nativePetAudio) return void playNativePetSound("call");
  const sound = pelicanAudio.value;
  if (!sound) return;
  sound.currentTime = 0;
  void sound.play().catch(() => { vocalizing.value = false; });
}

function openApp() {
  void api.showMainWindow().catch(() => {});
}

/** 只有用户主动查看且原生窗口聚焦后，审批气泡才会取脱敏预览。 */
function openApprovals() {
  if (!unlocked.value) return void api.showMainWindow("approvals").catch(() => {});
  window.clearTimeout(moveTimer);
  historyOpen.value = false;
  selectedId.value = null;
  approvalListOpen.value = true;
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
  else lockActivity();
  verifying.value = false;
}

let visibilityRevision = 0;
let panelRevision = 0;
let nearRevision = 0;
async function syncWindow() {
  // 保险库可能已到期但定时巡检尚未广播。核验完成前不挂载任何上一轮活动详情。
  verifying.value = true;
  touch();
  now.value = Date.now();
  const wasUnlocked = unlocked.value;
  await refreshVault();
  if (disposed || !enabled.value) return;
  void refreshApprovals();
  // 刚解锁时由 unlocked 监听器刷新。
  if (wasUnlocked) void refreshConnections();
}
onMounted(() => {
  window.addEventListener("keydown", handleEscape);
  // 停用时保留同次解锁的活动订阅，以便恢复后能接上执行中的任务。
  void activity.init(() => unlocked.value).catch(() => {});
  void Promise.allSettled([
    getCurrentWindow().onMoved(moved),
    listen<boolean>("float-panel", ({ payload }) => {
      panelRevision++;
      panelOpen.value = payload;
      // 切换失败回退到经典模式时，原生窗口也会恢复为完整尺寸。
      if (!payload) resetLayout();
    }),
    listen<boolean>("float-pet-near", ({ payload }) => {
      nearRevision++;
      petNear.value = payload;
    }),
    listen<boolean>("float-enabled", ({ payload }) => {
      visibilityRevision++;
      enabled.value = payload;
      if (!payload) {
        panelRevision++;
        nearRevision++;
        approvalVersion++;
        connectionVersion++;
        panelOpen.value = false;
        petNear.value = false;
        verifying.value = false;
        deadlines.value = [];
        connected.value = 0;
        interrupted.value = 0;
        interruptedIds.value = [];
        dismissedInterruptedIds.value.clear();
        resetLayout();
      }
    }),
    listen("float-preferences-error", () => {
      preferenceError.value = true;
      window.clearTimeout(preferenceTimer);
      preferenceTimer = window.setTimeout(() => { preferenceError.value = false; }, 3000);
    }),
    listen("approvals-updated", refreshApprovals),
    listen("connection-health", refreshConnections),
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
        case "restore":
          if (compact.value) await setParking("expand");
          else if (parked.value) await setParking("restore");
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
      const panelVersion = panelRevision;
      const nearVersion = nearRevision;
      void api.floatPetNear().then(near => {
        if (!disposed && nearVersion === nearRevision) petNear.value = near;
      }).catch(() => {});
      void api.floatPanelOpen().then(open => {
        if (!disposed && panelVersion === panelRevision) panelOpen.value = open;
      }).catch(() => {});
      void api.getFloatEnabled().then(value => {
        if (disposed || version !== visibilityRevision) return;
        enabled.value = value;
        if (!value) void refreshVault();
      }).catch(() => {});
    }
  });
});

watch(enabled, shown => {
  window.clearInterval(timer);
  if (!shown) return;
  let ticks = 0;
  timer = window.setInterval(() => {
    now.value = Date.now();
    ticks++;
    // 系统拒绝激活后台窗口时不会再有失焦事件，鼠标离开且无人操作后收起临时面板。
    if (panel.value && !hover.value && !document.hasFocus() && now.value - lastInteraction >= 12000) {
      dismissPanel();
    }
    if (classic.value && !compact.value && !parked.value && !keepExpanded.value && now.value - lastInteraction >= 30000) {
      void setParking("compact");
    }
    if (ticks % 10 === 0) {
      void refreshApprovals();
      void refreshVault();
      if (publishFailed && !publishing) void publishStatus();
    }
    if (ticks % 15 === 0) void refreshConnections();
  }, 1000);
});

onUnmounted(() => {
  disposed = true;
  window.removeEventListener("keydown", handleEscape);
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
  <div class="float-root" :data-tone="signal" :data-task="task" :data-mode="preferences.mode"
    :style="{ '--opacity': panel || speaking ? 1 : preferences.opacity / 100 }"
    :class="{ 'is-panel': panel, 'is-pet': pet && !speaking, 'is-running': riding, 'is-busy': busy, 'is-parked': parked || compact, 'is-compact': compact, 'is-urgent': urgent, 'is-answering': answering, 'is-speaking': speaking }"
    @mouseenter="enter" @mouseleave="leave" @focusin="touch" @pointerdown="touch"
    @contextmenu.prevent.stop="openMenu"
  >
    <template v-if="!nativePetAudio">
      <audio ref="pelicanAudio" :src="pelicanCallUrl" preload="auto" hidden
        @playing="vocalizing = true" @ended="vocalizing = false" @pause="vocalizing = false" />
      <audio ref="bellAudio" :src="bellUrl" preload="auto" hidden
        @playing="ringing = true" @ended="ringing = false" @pause="ringing = false" />
    </template>

    <div v-if="showDetails && verifying" class="verifying" role="status">正在核对保险库状态…</div>
    <PelicanApprovals v-else-if="frame === 'review' && canSpeak"
      :deadlines="deadlines" :now="now" :panel="panel"
      @back="approvalListOpen = false" @dismiss="dismissPanel" @update="refreshApprovals" />
    <div v-else-if="frame === 'notice' && canSpeak" class="knock">
      <button type="button" class="ask" :aria-label="`${approvals} 条待审批，查看请求，剩余 ${seconds} 秒`" @click="openApprovals">
        <strong>{{ countLabel(approvals) }} 条待审批</strong>
        <span>点开核对 · {{ seconds }} 秒</span>
        <svg class="ask-tail" viewBox="0 0 16 20" aria-hidden="true">
          <path d="M2 1Q7 8 15 11Q11 17 2 19" stroke="#1d3a48" stroke-width="2" stroke-linejoin="round" />
        </svg>
      </button>
      <PelicanPet task="idle" answering :urgent="urgent" aria-hidden="true" />
      <button type="button" class="snooze" aria-label="暂时收起提醒" title="暂时收起提醒" @click="quietNotice"><CloseOutline /></button>
    </div>

    <div v-else-if="enabled && pet && !verifying && riding" class="pet-run" :class="{ faded: petNear }">
      <PelicanRide :task="task" riding :compact="smallBike" :busy="busy" :answering="false" :urgent="false"
        :nodding="false" :vocalizing="false" :ringing="false" />
    </div>
    <PelicanPet v-else-if="enabled && pet && !verifying" :task="task" :answering="answering" :urgent="urgent" :scene="weather"
      :class="{ 'opening-bubble': openingBubble }" :near="petNear"
      :count="task === 'interrupted' ? interrupted : moodCount" :aria-label="statusLabel" />

    <button v-else-if="enabled && (parked || compact)" class="parking-tab" type="button" :aria-label="parkingLabel + ' 展开鹈鹕悬浮窗'"
      :title="parkingLabel || '展开鹈鹕悬浮窗'" @click="setParking(compact ? 'expand' : 'restore')">
      <PelicanPet :task="task" :answering="answering" :urgent="urgent" aria-hidden="true" />
      <span v-if="parkingCount" class="parking-count" :class="{ alert: !answering && failures.length }">
        {{ !answering && failures.length ? "!" : "" }}{{ countLabel(parkingCount) }}
      </span>
    </button>

    <section v-else-if="showDetails && historyOpen" class="history" aria-label="近期活动">
      <header :data-tauri-drag-region="classic ? '' : undefined">
        <button ref="backButton" type="button" class="icon-button" title="返回" aria-label="返回" @click="toggleHistory">
          <ArrowBackOutline />
        </button>
        <strong>近期活动</strong>
        <button v-if="answering" type="button" class="history-approval" @click="openApprovals">
          {{ countLabel(approvals) }} 条待审批
        </button>
        <span v-else class="history-total">{{ recent.length }} 条</span>
        <button v-if="panel" type="button" class="icon-button panel-close" aria-label="收起面板" title="收起面板 (Esc)" @click="dismissPanel">
          <CloseOutline />
        </button>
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

    <div v-else-if="showDetails" class="rider" :class="{ 'at-rest': smallBike, 'has-storm': !panel && !riding && isStorm }"
      :data-tauri-drag-region="classic ? '' : undefined">
      <div class="scene" :data-tauri-drag-region="classic ? '' : undefined"
        :title="classic ? '拖动可移动位置，右键打开菜单' : '点鹈鹕听叫声，点车铃打招呼，按 Esc 收起'">
        <PelicanRide v-if="panel || riding" :task="task" :riding="riding" :compact="smallBike" :busy="busy" :answering="answering" :urgent="urgent"
          :nodding="nodding" :vocalizing="vocalizing" :ringing="ringing" />
        <PelicanPet v-else :task="task" :answering="answering" :urgent="urgent" :compact="smallBike"
          :scene="weather" :greeting="greeting || ringing" :singing="vocalizing" :ringing="ringing"
          :nodding="nodding" :hide-storm-badge="true" :aria-label="statusLabel" />
        <button v-if="!panel && !riding && isStorm" type="button" class="alert-dismiss"
          aria-label="消除异常提示" title="点击消除异常提示" @pointerdown.stop @click.stop="dismissStormAlert">!</button>
        <button ref="historyButton" type="button" class="icon-button history-open"
          title="近期活动" aria-label="近期活动" @click="toggleHistory">
          <TimeOutline />
        </button>
        <button v-if="answering" type="button" class="badge" :aria-label="`${approvals} 条待审批，${actionLabel}`"
          :title="actionLabel" @click="openApprovals">
          {{ countLabel(approvals) }}
        </button>
        <button v-else-if="classic" type="button" class="icon-button park-button" title="靠边停车" aria-label="靠边停车" @click="setParking('park')">
          <svg viewBox="0 0 20 20" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="m3 5 5 5-5 5m6-10 5 5-5 5m8-12v14" />
          </svg>
        </button>
        <button v-if="panel" type="button" class="icon-button panel-close" aria-label="收起面板" title="收起面板 (Esc)" @click="dismissPanel">
          <CloseOutline />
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
              <strong>{{ unlocked ? "查看请求" : "去解锁" }}</strong>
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
.float-root:not(.is-pet):hover, .float-root:has(:focus-visible) { opacity: 1; }
.float-root.is-pet { padding: 0; pointer-events: none; }
/* 原生窗口先扩到审批尺寸，布局回执随后才到。过渡帧仍按原场景尺寸绘制。 */
.float-root.is-pet > .desktop-pet, .float-root.is-pet > .pet-run {
  position: absolute; bottom: 0; right: 0; max-width: 72px; max-height: 64px;
}
.float-root.is-pet > .pet-run { max-width: 140px; max-height: 78px; }
/* WebKitGTK 在透明窗口扩展时会保留旧姿态，不能在对话气泡下多画一帧待机鹈鹕。 */
.float-root.is-pet > .desktop-pet.opening-bubble { visibility: hidden; }
.verifying { display: grid; place-items: center; height: 100%; background: #101d30; border-radius: 17px; }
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
[data-tauri-drag-region] { cursor: grab; }
.scene { flex: 1; min-height: 0; position: relative; overflow: hidden; }
.scene[data-tauri-drag-region]:active { cursor: grabbing; }
.scene button { position: absolute; border-radius: 50%; }
.icon-button, .badge, .receipt {
  width: 24px; height: 24px; border-radius: 50%; color: #f1f6ff;
  background: #08172ebf; border: 1px solid #c4e5ff42;
}
.icon-button:hover { background: #26456d; border-color: #baddff; }
.history-open { top: 6px; left: 6px; }
.park-button, .badge, .scene .panel-close { top: 6px; right: 6px; }
.is-panel .badge { top: 34px; left: 6px; right: auto; }
.scene .badge, .scene .receipt {
  width: auto; min-width: 24px; padding: 0 4px; border-radius: 12px; background: #a72943;
  color: #fff; border-color: #ffc2b6; font-weight: 700; font-variant-numeric: tabular-nums;
}
.scene .alert-dismiss {
  top: 2px; right: 2px; min-width: 18px; height: 18px; padding: 0 5px; border-radius: 9px;
  background: #a72943; color: #fff; border: 1px solid #ffc2b6; z-index: 3;
  font: 700 11px/16px var(--sans); font-variant-numeric: tabular-nums; cursor: pointer;
}
.scene .alert-dismiss:hover { background: #ca3653; }
.has-storm .park-button { right: 32px; }
.at-rest.has-storm .park-button { right: 24px; }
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
  border-bottom: 1px solid var(--line); background: var(--surface-raised);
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

/* 桌面只留下鹈鹕和自行车。状态、历史与停靠入口在靠近时出现。 */
.float-root.is-parked, .float-root.is-speaking { padding: 0; }
.parking-tab, [data-mode="classic"] .rider {
  border: none; background: transparent; box-shadow: none; border-radius: 0;
}
.pet-run { width: 100%; height: 100%; transition: opacity .15s ease; }
.pet-run.faded { opacity: 0; }
[data-mode="classic"] .road {
  border: none; border-radius: 16px; overflow: hidden;
  box-shadow: 0 1px 2px #081e3957;
}
[data-mode="classic"] .scene :is(.icon-button, .receipt), .at-rest .road {
  opacity: 0; transition: opacity .17s ease; pointer-events: none;
}
[data-mode="classic"] .rider:is(:hover, :focus-within) .scene :is(.icon-button, .receipt),
.at-rest:is(:hover, :focus-within) .road {
  opacity: 1; pointer-events: auto;
}
.at-rest .road { position: absolute; bottom: 1px; left: 3px; right: 3px; height: 24px; }
.at-rest .status-button { padding: 0 6px; align-items: center; }
.at-rest .status-title { font-size: 11px; gap: 4px; white-space: nowrap; }
.at-rest .status-detail, .at-rest .tracks { display: none; }
.at-rest .scene .icon-button, .at-rest .scene .receipt { top: 2px; z-index: 1; }
.at-rest .scene .receipt { left: 27px; }
.at-rest .history-open { left: 0; }
.at-rest .park-button { right: 0; }
.at-rest .scene > :is(.desktop-pet, .ride) { height: auto; aspect-ratio: 150 / 108; }
.at-rest .pelican-call { top: 6%; left: 33%; width: 60%; height: 36%; }
.at-rest .scene .cargo-hit { top: 25%; left: 5%; width: 21%; height: 22%; }
.at-rest .bell-hit { top: 25%; left: 63%; width: 17%; height: 21%; }
.knock { --paper: #fff7df; position: relative; height: 100%; filter: drop-shadow(0 2px 2px #172d4455); }
.knock .desktop-pet { position: absolute; width: 86px; height: 78px; bottom: 0; right: 0; transform: scaleX(-1); }
.knock .ask {
  position: absolute; top: 9px; left: 4px; width: 121px; height: 60px; flex-direction: column; gap: 3px;
  border-radius: 20px; border: 2px solid #1d3a48; background: var(--paper); color: #183747;
}
.ask .ask-tail { position: absolute; right: -15px; top: 19px; width: 16px; height: 20px; fill: var(--paper); }
.ask strong { font-size: 14px; }
.ask span { font-size: 11px; font-variant-numeric: tabular-nums; color: #81512a; }
.ask:hover { --paper: #ffeab6; }
.is-urgent .ask { --paper: #ffe6d8; color: #a1273a; }
.snooze {
  position: absolute; right: 3px; top: 2px; width: 22px; height: 22px; border-radius: 50%;
  background: #183747; color: #fff; opacity: 0; transition: opacity .2s;
}
.knock:hover .snooze, .snooze:focus-visible { opacity: 1; }
.parking-count {
  position: absolute; top: 2px; right: 3px; padding: 0 4px; min-width: 16px; background: var(--signal);
  color: #101e33; font: 700 10px/15px var(--sans); border-radius: 8px; font-variant-numeric: tabular-nums;
}
@media (prefers-reduced-motion: reduce) {
  .float-root, .float-root :deep(*) { animation: none !important; transition: none !important; }
}
</style>
