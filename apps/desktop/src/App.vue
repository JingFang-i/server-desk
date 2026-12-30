<script setup lang="ts">
import { computed, defineAsyncComponent, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import {
  NButton, NConfigProvider, NDialogProvider, NIcon, NInput, NMessageProvider,
  NModal, NNotificationProvider, NResult, NSpin, NTooltip, darkTheme, dateZhCN,
  zhCN, type GlobalThemeOverrides, type InputInst,
} from "naive-ui";
import {
  ArchiveOutline, ChevronForwardOutline, DocumentTextOutline, GitCompareOutline,
  LockClosedOutline, PulseOutline, SearchOutline, ServerOutline, SettingsOutline, ShieldCheckmarkOutline, SpeedometerOutline, SparklesOutline,
} from "@vicons/ionicons5";
import { emitTo, listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, type VaultStatus, type PendingApproval } from "./api";
import logoUrl from "./assets/logo.png";
import ApprovalAlert from "./components/ApprovalAlert.vue";
import NexusApprovalPortal from "./components/NexusApprovalPortal.vue";
import PelicanLauncher from "./components/PelicanLauncher.vue";
import ServerRoomStage from "./components/ServerRoomStage.vue";
import WindowsAppMenu from "./components/WindowsAppMenu.vue";
import UpdatePrompt from "./components/UpdatePrompt.vue";

import LockGate from "./views/LockGate.vue";
import { activityLabel, currentStageText, toolLabel, useActivityStore } from "./stores/activity";
import { matchesServer, useServersStore } from "./stores/servers";
import { useSpatialStore } from "./stores/spatial";

const pages = {
  servers: { label: "服务器", icon: ServerOutline, view: defineAsyncComponent(() => import("./views/ServersView.vue")) },
  desk: { label: "AI 工作台", icon: SparklesOutline, view: defineAsyncComponent(() => import("./views/WorkbenchView.vue")) },
  health: { label: "运维中心", icon: SpeedometerOutline, view: defineAsyncComponent(() => import("./views/HealthView.vue")) },
  tasks: { label: "任务中心", icon: PulseOutline, view: defineAsyncComponent(() => import("./views/TasksView.vue")) },
  audit: { label: "审计日志", icon: DocumentTextOutline, view: defineAsyncComponent(() => import("./views/AuditView.vue")) },
  changes: { label: "变更记录", icon: GitCompareOutline, view: defineAsyncComponent(() => import("./views/ChangeLogView.vue")) },
  backup: { label: "备份恢复", icon: ArchiveOutline, view: defineAsyncComponent(() => import("./views/BackupView.vue")) },
  settings: { label: "设置", icon: SettingsOutline, view: defineAsyncComponent(() => import("./views/SettingsView.vue")) },
};
type PageKey = keyof typeof pages;
const navGroups = [
  { title: "工作区", keys: ["servers", "desk", "health", "tasks", "audit", "changes"] },
  { title: "系统管理", keys: ["backup", "settings"] },
] as const;
const page = ref<PageKey>("servers");
const deskHost = ref("");
const deskLanding = ref<{ all: boolean }>();
const deskCount = ref(0);
let attentionVersion = 0;
let attentionTimer: number | undefined;
function scheduleAttention() {
  if (!unlocked.value || disposed || attentionTimer!=null) return;
  attentionTimer=window.setTimeout(async()=>{
    attentionTimer=undefined;
    const version=++attentionVersion;
    if (!unlocked.value || disposed) return;
    const n=await api.workbenchAttention().catch(()=>0);
    if (version===attentionVersion && unlocked.value && !disposed) deskCount.value=Number.isSafeInteger(n) ? n : 0;
  },350);
}
const navCollapsed = ref(localStorage.getItem("serverdesk.navCollapsed") === "true");
function toggleNavigation() {
  navCollapsed.value = !navCollapsed.value;
  localStorage.setItem("serverdesk.navCollapsed", String(navCollapsed.value));
}

const vault = ref<VaultStatus | null>(null);
const booted = ref(false);
const vaultError = ref(false);
let vaultVersion = 0;
const unlocked = computed(() => vault.value?.unlocked === true);
const approvalSnapshot = ref<PendingApproval[] | null>();
const approvalCount = computed(() => approvalSnapshot.value?.length ?? 0);
const approvalFocus = ref<{ id: string } | null>(null);
function updateApprovals(list: PendingApproval[] | null) {
  if (!unlocked.value) return;
  approvalSnapshot.value = list;
}
const auditFailures = ref(0);
const taskId = ref("");
const backupId = ref("");
function openTask(id: string) {
  if (!unlocked.value) return;
  taskId.value = id;
  page.value = "tasks";
}
function openBackup(id: string) {
  backupId.value = id;
  page.value = "changes";
}
async function refreshFailures() {
  const count = await api.auditFailures().catch(() => 0);
  auditFailures.value = Math.max(auditFailures.value, count);
}
const approvalAlert = ref<InstanceType<typeof ApprovalAlert> | null>(null);
function refreshApprovals() {
  // 连续两次失败也必须通知审批页结束加载。重试期间不展示上次失效的快照。
  if (approvalSnapshot.value === null) approvalSnapshot.value = undefined;
  void approvalAlert.value?.refresh();
}
const activity = useActivityStore();
const servers = useServersStore();
const spatial = useSpatialStore();
const latestActivity = computed(() => activity.entries[0]);
const searchOpen = ref(false);
const query = ref("");
const activeResult = ref(0);
const searchInput = ref<InputInst | null>(null);
const focusRequest = ref<{ id: string } | { connected: true } | { interrupted: true } | null>(null);

const rootStyle = getComputedStyle(document.documentElement);
const isWindows = /^Win/i.test(navigator.platform) || /\bWindows\b/i.test(navigator.userAgent);
const updater = ref<InstanceType<typeof UpdatePrompt> | null>(null);
function checkForUpdates() { void updater.value?.check(true); }
const searchShortcut = /Mac/.test(navigator.platform) ? "⌘ K" : "Ctrl K";
const token = (name: string) => rootStyle.getPropertyValue(name).trim();
const theme: GlobalThemeOverrides = {
  common: {
    primaryColor: token("--accent"),
    primaryColorHover: token("--accent-hover"),
    primaryColorPressed: token("--accent-pressed"),
    primaryColorSuppl: token("--accent"),
    infoColor: token("--accent"),
    successColor: token("--success"),
    warningColor: token("--warning"),
    errorColor: token("--danger"),
    bodyColor: token("--canvas"),
    cardColor: token("--surface"),
    modalColor: token("--surface"),
    popoverColor: token("--popover"),
    textColor1: token("--text"),
    textColor2: token("--emphasis"),
    textColor3: token("--muted"),
    placeholderColor: token("--placeholder"),
    inputColor: token("--field"),
    fontFamily: token("--sans"),
    fontFamilyMono: token("--mono"),
    borderColor: token("--line"),
    dividerColor: token("--line-soft"),
    borderRadius: token("--radius-control"),
  },
  Button: {
    textColorPrimary: token("--ink"), textColorHoverPrimary: token("--ink"), textColorPressedPrimary: token("--ink"),
    textColorFocusPrimary: token("--ink"), fontWeightStrong: "600", border: "1px solid var(--control-line)",
  },
  Card: { borderRadius: token("--radius-panel"), paddingSmall: "16px 18px", titleFontSizeSmall: "15px" },
  Input: { border: "1px solid var(--control-line)" },
  InternalSelection: { border: "1px solid var(--control-line)" },
  Drawer: { color: token("--surface") },
  Empty: { textColor: token("--muted"), iconColor: token("--muted") },
  DataTable: {
    tdColor: token("--surface"), thColor: token("--field"), tdColorHover: token("--surface-raised"),
    thTextColor: token("--muted"), borderColor: token("--line-soft"),
  },
};

const pageResults = (Object.keys(pages) as PageKey[]).map((key) => ({ key, ...pages[key] }));
const results = computed(() => {
  const keyword = query.value.trim();
  const matchingServers = keyword
    ? servers.servers.filter((server) => matchesServer(server, keyword)).slice(0, 8)
    : [];
  return [
    ...matchingServers.map(({ id, name, host, port }) => ({ key: id, label: name, hint: `${host}:${port}`, icon: ServerOutline, target: "servers" as const, serverId: id })),
    ...pageResults.filter(({ key, label }) => label.includes(keyword) || key.includes(keyword.toLowerCase())
      || (key === "desk" && ["排查", "服务拓扑", "事件中心", "修复", "复盘", "增强值守", "工作台", "investigate"].some(term => term.includes(keyword.toLowerCase())))
      || (key === "health" && ["巡检", "健康", "自动值守", "AI 研判", "异常", "inspect_health"].some(term => term.toLowerCase().includes(keyword.toLowerCase()))))
      .map(({ key, label, icon }) => ({ key, label, icon, hint: "页面", target: key, serverId: null })),
  ];
});

let selectedSearchResult: (typeof results.value)[number] | null = null;
const seenApprovalIds = new Set<string>();

watch(query, () => { activeResult.value = 0; });
watch(approvalSnapshot, (list) => {
  spatial.approvalCount = list?.length ?? 0;
  spatial.approvalServerNames = (list ?? [])
    .map((item) => item.serverName)
    .filter((name): name is string => Boolean(name));
  if (!unlocked.value) {
    seenApprovalIds.clear();
    return;
  }
  if (!list) return;
  const hadPending = seenApprovalIds.size > 0;
  const hasNew = list.some((item) => !seenApprovalIds.has(item.id));
  seenApprovalIds.clear();
  for (const item of list) seenApprovalIds.add(item.id);
  if (hasNew && list.length > 0) {
    spatial.approvalsDismissed = false;
    spatial.approvalsPortalOpen = true;
    if (page.value === "servers") spatial.focusedGroupKey = null;
  } else if (
    list.length === 0
    && hadPending
    && spatial.approvalsPortalOpen
    && !document.querySelector(".command-grants")
  ) {
    // 所有待审批处理完毕后自动收起审批窗；保留空态手动点开管理「长期授权」或读取失败告警。
    spatial.approvalsPortalOpen = false;
    spatial.approvalsDismissed = false;
    approvalFocus.value = null;
  }
});
watch(page, (key) => {
  document.title = `ServerDesk · ${pages[key].label}`;
  if (key !== "servers" && unlocked.value) {
    spatial.stageMode = "ambient";
  }
}, { immediate: true });
watch(unlocked, (ready) => {
  if (ready) {
    // 只通知悬浮窗重新确认锁定状态，不跨窗口传递凭据或资产。
    void emitTo("activity-float", "vault-unlocked").catch(() => {});
    void refreshFailures();
    scheduleAttention();
    void activity.init(() => unlocked.value).catch(() => {});
    void approvalAlert.value?.refresh();
    if (page.value !== "servers") spatial.stageMode = "ambient";
  } else {
    void emitTo("activity-float", "vault-locked").catch(() => {});
    taskId.value = backupId.value = "";
    activity.clear();
    spatial.clearVaultData();
    ++attentionVersion;
    deskCount.value=0;
    window.clearTimeout(attentionTimer);
    attentionTimer=undefined;
    deskHost.value = "";
    servers.clear();
    searchOpen.value = false;
    selectedSearchResult = null;
    approvalSnapshot.value = undefined;
    approvalFocus.value = null;
    seenApprovalIds.clear();
    query.value = "";
    focusRequest.value = null;
  }
});

const pageBindings = computed(() => {
  if (page.value === "servers") return { focusRequest: focusRequest.value, onFocusHandled: clearFocusRequest };
  if (page.value === "desk") return { hostId: deskHost.value, landing: deskLanding.value, onTask: openTask, onApprovals: () => openApprovals(),
    onSettings: () => navigate("settings"), onHealth: () => navigate("health"), onServers: () => navigate("servers") };
  if (page.value === "health") return { onTask: openTask, onSettings: () => navigate("settings"),
    onInvestigate: (id: string) => { deskHost.value = id; navigate("desk"); },
    onServer: (id?: string) => { focusRequest.value = id ? { id } : null; navigate("servers"); } };
  if (page.value === "tasks") return { taskId: taskId.value, onOpenBackup: openBackup, onApprovals: () => openApprovals(), onAudit: () => navigate("audit"), onServer: (id: string) => { focusRequest.value = { id }; navigate("servers"); } };
  if (page.value === "changes") return { backupId: backupId.value, onTask: openTask };
  if (page.value === "audit") return { onTask: openTask };
  return {};
});

function clearFocusRequest() {
  focusRequest.value = null;
}

function openApprovals(focusId?: string) {
  if (!unlocked.value) return;
  if (page.value !== "servers") {
    deskHost.value = "";
    deskLanding.value = undefined;
    taskId.value = backupId.value = "";
    page.value = "servers";
  }
  spatial.focusedGroupKey = null;
  spatial.approvalsDismissed = false;
  spatial.approvalsPortalOpen = true;
  if (focusId) {
    // 重新读取完整预览，即使已经打开审批浮窗也不能用旧快照定位。
    approvalSnapshot.value = undefined;
    approvalFocus.value = { id: focusId };
    void approvalAlert.value?.refresh();
  } else {
    approvalFocus.value = null;
  }
}

function closeApprovals() {
  spatial.approvalsPortalOpen = false;
  spatial.approvalsDismissed = true;
  approvalFocus.value = null;
}

function toggleApprovals() {
  if (spatial.approvalsPortalOpen) closeApprovals();
  else openApprovals();
}

function navigate(key: PageKey) {
  if (key !== "desk") { deskHost.value = ""; deskLanding.value=undefined; }
  scheduleAttention();
  taskId.value = backupId.value = "";
  approvalFocus.value = null;
  page.value = key;
}

function openIncidents() {
  deskHost.value="";
  deskLanding.value={all:true};
  navigate("desk");
}

function openSearch() {
  if (!unlocked.value || searchOpen.value || selectedSearchResult) return;
  query.value = "";
  activeResult.value = 0;
  searchOpen.value = true;
  if (page.value !== "servers" && !servers.servers.length && !servers.loading) void servers.load();
}

function chooseResult(result: (typeof results.value)[number]) {
  selectedSearchResult = result;
  searchOpen.value = false;
}

function finishSearch() {
  const result = selectedSearchResult;
  selectedSearchResult = null;
  query.value = "";
  if (!result || !unlocked.value) return;
  if (result.serverId) focusRequest.value = { id: result.serverId };
  navigate(result.target);
}

function onResultKey(event: KeyboardEvent) {
  if (event.isComposing || event.keyCode === 229 || !results.value.length) return;
  const index = Math.min(activeResult.value, results.value.length - 1);
  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    event.preventDefault();
    const step = event.key === "ArrowDown" ? 1 : -1;
    activeResult.value = (index + step + results.value.length) % results.value.length;
    void nextTick(() => document.getElementById(`search-result-${activeResult.value}`)?.scrollIntoView({ block: "nearest" }));
  } else if (event.key === "Enter") {
    event.preventDefault();
    chooseResult(results.value[index]);
  }
}

function onShortcut(event: KeyboardEvent) {
  if (isWindows && event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey &&
    !event.isComposing && event.keyCode !== 229 && ["u", "l"].includes(event.key.toLowerCase())) {
    event.preventDefault();
    if (event.repeat) return;
    if (event.key.toLowerCase() === "u") checkForUpdates();
    else if (unlocked.value) void lockVault();
    return;
  }
  if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey ||
    event.key.toLowerCase() !== "k" || event.isComposing || event.keyCode === 229 ||
    !unlocked.value || document.activeElement?.closest('[role="dialog"], [aria-modal="true"]')) return;
  event.preventDefault();
  openSearch();
}

async function refreshVault() {
  const version = ++vaultVersion;
  try {
    const status = await api.vaultStatus();
    if (version !== vaultVersion) return;
    vault.value = status;
    vaultError.value = false;
  } catch {
    if (version === vaultVersion && !vault.value) vaultError.value = true;
  } finally {
    if (version === vaultVersion) booted.value = true;
  }
}

async function lockVault() {
  try {
    await api.vaultLock();
    if (vault.value) vault.value = { ...vault.value, unlocked: false };
    void refreshVault();
  } catch {
    void refreshVault();
  }
}

async function openNotificationPage() {
  const target = await api.takeNotificationPage().catch(() => null);
  if (!target || disposed) return;
  if (target === "approvals") return openApprovals();
  if (target === "health") return openIncidents();
  if (target === "servers") focusRequest.value = { interrupted: true };
  navigate(target);
}

const listeners: UnlistenFn[] = [];
let disposed = false;
let pollTimer: number | undefined;

onMounted(() => {
  void refreshVault();
  window.addEventListener("keydown", onShortcut);
  void Promise.allSettled([
    listen("notification-open", openNotificationPage),
    listen("health-updated", scheduleAttention),
    listen("workbench-updated", scheduleAttention),
    listen<number>("audit-write-failed", ({ payload }) => { auditFailures.value = Math.max(auditFailures.value, payload); }),
    listen("vault-locked", () => {
      if (vault.value) vault.value = { ...vault.value, unlocked: false };
      void refreshVault();
    }),
    listen("menu-lock-vault", lockVault),
    listen<string>("navigate", ({ payload }) => {
      if (payload === "desk-incidents") return openIncidents();
      if (payload.startsWith("task:")) return openTask(payload.slice(5));
      if (payload === "approvals") return openApprovals();
      if (payload.startsWith("approval:")) return openApprovals(payload.slice("approval:".length));
      if (unlocked.value && payload === "interrupted") {
        focusRequest.value = { interrupted: true };
        navigate("servers");
        return;
      }
      if (unlocked.value && (payload === "connected" || payload.startsWith("server:"))) {
        focusRequest.value = payload === "connected" ? { connected: true } : { id: payload.slice(7) };
        navigate("servers");
        return;
      }
      if (Object.prototype.hasOwnProperty.call(pages, payload)) navigate(payload as PageKey);
    }),
  ]).then((results) => {
    for (const result of results) {
      if (result.status !== "fulfilled") continue;
      if (disposed) result.value();
      else listeners.push(result.value);
    }
    if (!disposed) void openNotificationPage();
  });
  pollTimer = window.setInterval(() => { if (unlocked.value) void refreshVault(); }, 20000);
});

onUnmounted(() => {
  disposed = true;
  window.clearTimeout(attentionTimer);
  window.removeEventListener("keydown", onShortcut);
  listeners.forEach((stop) => stop());
  if (pollTimer) window.clearInterval(pollTimer);
});
</script>

<template>
  <n-config-provider :theme="darkTheme" :theme-overrides="theme" :locale="zhCN" :date-locale="dateZhCN" style="height: 100%">
    <n-message-provider :key="String(unlocked)">
      <n-notification-provider placement="top-right" :max="3">
        <ApprovalAlert ref="approvalAlert" :current-page="page" :unlocked="unlocked" @snapshot="updateApprovals" @open="openApprovals()" />
        <n-dialog-provider>
          <ServerRoomStage :unlocked="unlocked" :page="page" :approval-count="approvalCount" @toggle-approvals="toggleApprovals" />
          <NexusApprovalPortal
            v-if="unlocked && page === 'servers' && spatial.approvalsPortalOpen"
            :snapshot="approvalSnapshot"
            :focus-request="approvalFocus"
            @updated="refreshApprovals"
            @open-audit="navigate('audit')"
            @task="openTask"
            @close="closeApprovals"
          />
          <UpdatePrompt ref="updater" />
          <WindowsAppMenu v-if="isWindows && !unlocked" class="startup-menu" :unlocked="false" @check="checkForUpdates" />
          <LockGate v-if="vault && !unlocked" :status="vault" @unlocked="refreshVault" />
          <div v-else-if="unlocked" class="workbench" :class="{ 'nav-compact': navCollapsed }">
            <aside class="workbench-nav">
              <div class="brand">
                <img class="brand-logo" :src="logoUrl" alt="" />
                <span class="brand-title">ServerDesk</span>
              </div>
              <nav id="main-nav" aria-label="主导航" class="nav-list">
                <div v-for="group in navGroups" :key="group.title" class="nav-group">
                  <h2 class="nav-label">{{ group.title }}</h2>
                  <n-tooltip v-for="key in group.keys" :key="key" placement="right" :delay="450" :disabled="page === key">
                    <template #trigger>
                      <button class="nav-item" :aria-current="page === key ? 'page' : undefined"
                        :aria-label="key === 'desk' && deskCount ? `AI 工作台，${deskCount} 项未确认` : pages[key].label"
                        @click="navigate(key)">
                        <n-icon :component="pages[key].icon" size="19" />
                        <span class="nav-label">{{ pages[key].label }}</span>
                        <span v-if="key === 'desk' && deskCount" class="nav-count" aria-hidden="true">{{ deskCount > 99 ? '99+' : deskCount }}</span>
                      </button>
                    </template>
                    {{ pages[key].label }}
                  </n-tooltip>
                </div>
              </nav>
              <n-tooltip placement="right">
                <template #trigger>
                  <button class="nav-lock" aria-label="锁定保险库" @click="lockVault">
                    <n-icon class="vault-icon" :component="ShieldCheckmarkOutline" size="22" />
                    <span class="nav-label">本地保险库<small>已解锁</small></span>
                    <n-icon :component="LockClosedOutline" size="18" />
                  </button>
                </template>
                锁定保险库
              </n-tooltip>
            </aside>
            <header class="workbench-header">
              <button class="nav-collapse" type="button" :aria-label="navCollapsed ? '展开侧栏' : '收起侧栏'"
                :title="navCollapsed ? '展开侧栏' : '收起侧栏'" :aria-expanded="!navCollapsed" aria-controls="main-nav" @click="toggleNavigation">
                <svg viewBox="0 0 20 20" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true">
                  <rect x="1.75" y="3" width="16.5" height="14" rx="2.5" />
                  <path d="M7 3v14" />
                </svg>
              </button>
              <h1>{{ pages[page].label }}</h1>
              <button v-if="auditFailures" class="track-link" role="alert" style="color:var(--danger)" @click="navigate('audit')">
                {{ auditFailures }} 条审计未写入
              </button>
              <div class="header-actions">
                <PelicanLauncher />
                <button class="search-trigger" aria-label="搜索服务器或页面" @click="openSearch">
                  <n-icon :component="SearchOutline" size="18" />
                  <span>全局搜索</span>
                  <kbd>{{ searchShortcut }}</kbd>
                </button>
                <WindowsAppMenu v-if="isWindows" :unlocked="unlocked" @check="checkForUpdates" @lock="lockVault" />
              </div>
            </header>
            <main class="workbench-content" :class="{ 'server-workspace': page === 'servers' }">
              <KeepAlive include="ServersView,AuditView">
                <component :is="pages[page].view" :key="page" class="space-page-view" v-bind="pageBindings" />
              </KeepAlive>
            </main>
            <footer id="mcp-space-bus" class="activity-track">
              <n-icon :component="PulseOutline" size="17" class="track-icon" />
              <span class="track-label">近期任务</span>
              <div class="track-lane" role="status" aria-live="polite">
                <Transition name="track" mode="out-in">
                  <span v-if="approvalCount" key="approval" class="track-item track-warning">
                    <span class="track-dot" />{{ approvalCount }} 条操作待审批
                  </span>
                  <span v-else-if="latestActivity" :key="latestActivity.id" class="track-item"
                    :class="{ 'track-running': latestActivity.running, 'track-success': latestActivity.ok, 'track-warning': latestActivity.status === 'unknown' || latestActivity.status === 'timeout',
                      'track-error': latestActivity.ok === false && latestActivity.status !== 'unknown' && latestActivity.status !== 'timeout' }">
                    <span class="track-dot" />
                    <span class="track-text">{{ latestActivity.server || "全局" }} · {{ toolLabel(latestActivity) }}</span>
                    <span class="track-state">{{ currentStageText(latestActivity, activity.stages) || activityLabel(latestActivity) }}</span>
                  </span>
                  <span v-else key="idle" class="track-item">暂无任务</span>
                </Transition>
              </div>
              <span v-if="activity.runningCount" class="track-running">{{ activity.runningCount }} 项执行中</span>
              <button v-if="approvalCount" class="track-link track-warning" @click="openApprovals()">
                处理审批<n-icon :component="ChevronForwardOutline" />
              </button>
              <button v-else-if="page !== 'tasks'" class="track-link" @click="openTask(latestActivity?.id ?? '')">
                查看任务<n-icon :component="ChevronForwardOutline" />
              </button>
              <button v-else class="track-link" @click="navigate('audit')">
                查看审计日志<n-icon :component="ChevronForwardOutline" />
              </button>
            </footer>
          </div>
          <div v-else class="startup-state">
            <n-result v-if="vaultError" status="error" title="暂时无法读取保险库状态">
              <template #footer><n-button @click="refreshVault">重试</n-button></template>
            </n-result>
            <n-spin v-else-if="!booted" description="正在读取保险库…" />
          </div>
          <n-modal v-if="unlocked" v-model:show="searchOpen" preset="card" title="搜索服务器或页面"
            class="search-palette" :auto-focus="false" @after-enter="searchInput?.focus()" @after-leave="finishSearch">
            <n-input ref="searchInput" v-model:value="query" clearable autofocus placeholder="名称、主机地址、标签或页面名"
              :input-props="{ 'aria-label': '搜索服务器或页面' }" @keydown="onResultKey" />
            <p v-if="!results.length" class="palette-empty" role="status">
              {{ servers.loading ? "正在加载服务器…" : servers.loadError ? "无法加载服务器，请在服务器页重试" : "没有匹配的结果" }}
            </p>
            <ul v-else class="palette-list">
              <li v-for="(result, index) in results" :id="`search-result-${index}`" :key="result.key">
                <button :class="{ 'result-active': index === activeResult }" @click="chooseResult(result)" @focus="activeResult = index">
                  <n-icon :component="result.icon" size="17" /><span :title="result.label">{{ result.label }}</span><small :title="result.hint">{{ result.hint }}</small>
                </button>
              </li>
            </ul>
            <div v-if="results.length" class="palette-keys"><kbd>↑ ↓</kbd> 选择 <kbd>Enter</kbd> 打开 <kbd>Esc</kbd> 关闭</div>
          </n-modal>
        </n-dialog-provider>
      </n-notification-provider>
    </n-message-provider>
  </n-config-provider>
</template>
