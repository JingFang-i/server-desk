<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from "vue";
import { NAlert, NButton, NEmpty, NIcon, NInput, NTag } from "naive-ui";
import { RefreshOutline, SearchOutline, TimeOutline } from "@vicons/ionicons5";
import { api, type AuditEntry, type ReviewEntry } from "../api";
import { reviewOutcome } from "../api/review";
import { buildTaskPipeline } from "../api/taskPipeline";
import { callOutcome } from "../api/callOutcome";
import { activityLabel, currentStageText, sizeLabel, toolLabel, useActivityStore, type ActivityItem } from "../stores/activity";
import { useSpatialStore } from "../stores/spatial";
import { useServersStore } from "../stores/servers";
import TaskPipeline from "../components/TaskPipeline.vue";
import TransferProgress from "../components/TransferProgress.vue";

const props = defineProps<{ taskId?: string }>();
const emit = defineEmits<{ openBackup: [id: string]; approvals: []; audit: []; server: [id: string] }>();
const activity = useActivityStore();
const spatial = useSpatialStore();
const servers = useServersStore();
const selectedId = ref("");
const query = ref("");
const filter = ref("全部");
const filters = ["全部", "执行中", "需关注", "手动", "AI"];
const rows = computed(() => activity.entries.filter(item => {
  if (filter.value === "执行中" && !item.running) return false;
  if (filter.value === "需关注" && item.ok !== false) return false;
  if (filter.value === "手动" && !item.manual || filter.value === "AI" && item.manual) return false;
  return [item.server, toolLabel(item), item.id].join(" ").toLowerCase().includes(query.value.trim().toLowerCase());
}));
const selected = computed(() => activity.entries.find(item => item.id === selectedId.value));
const selectedLiveStages = computed(() => selectedId.value ? activity.stages[selectedId.value] ?? [] : []);
const records = ref<AuditEntry[]>([]);
const reviews = ref<ReviewEntry[]>([]);
const loading = ref(false);
const error = ref(false);
const now = ref(Date.now());
let version = 0;
const timer = window.setInterval(() => {
  if (activity.runningCount > 0) now.value = Date.now();
}, 1000);
onUnmounted(() => {
  version++;
  window.clearInterval(timer);
  spatial.highlightedServerId = null;
});
function miniDots(item: ActivityItem) {
  return buildTaskPipeline({
    task: item,
    liveStages: activity.stages[item.id] ?? [],
    auditRecords: item.id === selectedId.value ? records.value : [],
    reviewRecords: item.id === selectedId.value ? reviews.value : [],
  });
}
function rowBadge(item: ActivityItem) {
  return currentStageText(item, activity.stages) || activityLabel(item);
}
function clock(ts: string) { return new Date(ts).toLocaleTimeString("zh-CN", { hour12: false }); }
function duration(item: ActivityItem) {
  const ms = Math.max(0, (item.running ? now.value : Date.parse(item.ts)) - item.startedAt);
  return ms < 1000 ? ms + " 毫秒" : (ms / 1000).toFixed(1) + " 秒";
}
function tone(item: ActivityItem) {
  if (item.running) return "info";
  if (item.cancelled) return "default";
  return callOutcome(item.status)?.type ?? (item.ok ? "success" : "error");
}
function backupFor(entry: AuditEntry) {
  if (!entry.ok || !["mcp_write_file","mcp_upload_file","mcp_restore_file","file_backup_restore"].includes(entry.action)) return "";
  return entry.outcome.match(/(?:^|\s)backup=([\w-]+)/)?.[1] ?? "";
}
const actions: Record<string,string> = {
  health_check: "主机巡检", mcp_inspect_health: "AI 巡检", health_diagnose: "AI 研判", health_watch: "值守设置",
  investigate: "分步排查",
  evidence: "采集排查证据",
  service_check: "核查应用服务",
  incident_update: "事件复盘与确认",
  topology_update: "应用拓扑设置",
  duty_update: "增强值守设置",
  recovery_plan: "服务修复预演",
  recovery_apply: "服务启动",
  recovery_verify: "修复复核",
  recovery_rollback: "服务回退",
  mcp_list_incidents: "AI 读取事件",
  mcp_service_topology: "AI 读取拓扑",
  mcp_approval_requested: "发起审批", mcp_approval_granted: "审批通过", mcp_approval_denied: "审批拒绝",
  command_grant_save: "保存长期授权", command_grant_use: "使用长期授权", command_grant_revoke: "撤销长期授权",
  ai_review: "AI 审查", mcp_call_finished: "最终回执", file_backup_restore: "文件回滚",
};
const target = computed(() => records.value.find(row => row.serverId));
const hasApproval = computed(() => records.value.some(row => row.action === "mcp_approval_requested"));
async function refresh() {
  const requestId = selectedId.value;
  const current = ++version;
  if (!requestId) { loading.value = false; return; }
  loading.value = true;
  error.value = false;
  try {
    const [auditRes, reviewRes] = await Promise.allSettled([
      api.auditPage(1, 200, undefined, undefined, undefined, { requestId }),
      api.aiReviewByRequest(requestId),
    ]);
    if (current !== version) return;
    if (auditRes.status === "fulfilled") {
      records.value = auditRes.value.entries.filter(row => row.requestId === requestId).reverse();
    } else {
      error.value = true;
    }
    reviews.value = reviewRes.status === "fulfilled" ? reviewRes.value : [];
  } catch {
    if (current === version) error.value = true;
  } finally {
    if (current === version) loading.value = false;
  }
}
watch(() => props.taskId, id => {
  query.value = "";
  filter.value = "全部";
  selectedId.value = id || activity.entries[0]?.id || "";
}, { immediate: true });
watch(rows, list => { if (!selectedId.value && list.length) selectedId.value = list[0].id; });
watch([filter, query], () => { selectedId.value = rows.value[0]?.id ?? ""; });
watch(selectedId, () => { records.value = []; reviews.value = []; void refresh(); }, { immediate: true });
watch([selected, () => servers.servers], ([item]) => {
  if (!item) { spatial.highlightedServerId = null; return; }
  const id = item.serverId || servers.servers.find((s) => s.name === item.server)?.id || null;
  spatial.highlightedServerId = id;
}, { immediate: true });
watch(() => selected.value?.running, (running, before) => {
  if (before && !running) void refresh();
});
</script>

<template>
  <div class="page tasks-page">
    <div class="toolbar">
      <div class="tabs">
        <button v-for="label in filters" :key="label" :aria-pressed="label === filter" @click="filter = label">
          {{ label }}<span v-if="label === '执行中' && activity.runningCount"> {{ activity.runningCount }}</span>
        </button>
      </div>
      <n-input v-model:value="query" clearable class="query" placeholder="搜索服务器、操作或编号" aria-label="搜索近期任务">
        <template #prefix><n-icon :component="SearchOutline" /></template>
      </n-input>
    </div>
    <div class="task-split">
      <section class="panel">
        <header><b>本次解锁的任务</b><span>{{ rows.length }} 项</span></header>
        <div class="scroll">
          <n-empty v-if="!rows.length" :description="activity.entries.length ? '没有匹配的任务' : '暂无新任务'">
            <template #icon><n-icon :component="TimeOutline" /></template>
            <template #extra><n-button size="small" @click="emit('audit')">查找历史审计</n-button></template>
          </n-empty>
          <button v-for="item in rows" :key="item.id" class="task" :aria-pressed="selectedId === item.id" @click="selectedId = item.id">
            <span class="row"><strong>{{ toolLabel(item) }}</strong><n-tag size="small" :type="tone(item)" :bordered="false">{{ rowBadge(item) }}</n-tag></span>
            <span class="row">
              <span class="target">{{ item.manual ? '手动' : 'AI' }} · {{ item.server || '全局' }}</span>
              <span class="mini-pipeline" aria-hidden="true">
                <i v-for="dot in miniDots(item)" :key="dot.id" :class="`dot-${dot.status}`" :title="`${dot.label}：${dot.badge}`" />
              </span>
              <time>{{ clock(item.ts) }}</time>
            </span>
          </button>
        </div>
      </section>
      <section class="panel">
        <header>
          <b>{{ selected ? toolLabel(selected) : "操作详情" }}</b>
          <n-button v-if="selectedId" quaternary size="small" :loading="loading" @click="refresh">
            <template #icon><n-icon :component="RefreshOutline" /></template>刷新
          </n-button>
        </header>
        <div v-if="selectedId" class="scroll detail">
          <div class="row overview">
            <strong>{{ selected?.server || target?.serverName || "全局操作" }}</strong>
            <n-tag v-if="selected" :type="tone(selected)" :bordered="false" size="small">{{ activityLabel(selected) }}</n-tag>
          </div>
          <p v-if="selected">{{ selected.manual ? "手动" : "AI" }} · {{ clock(new Date(selected.startedAt).toISOString()) }} 开始 · 用时 {{ duration(selected) }}
            <template v-if="selected.bytes != null && !selected.running"> · {{ sizeLabel(selected.bytes) }}</template>
          </p>
          <code>{{ selectedId }}</code>
          <TaskPipeline
            :task="selected"
            :live-stages="selectedLiveStages"
            :audit-records="records"
            :review-records="reviews"
          />
          <TransferProgress v-if="selected?.running && selected.tool.startsWith('sftp_')" :key="selected.id" :task="selected" />
          <n-alert v-if="selected?.status === 'unknown' || selected?.status === 'timeout'" type="warning">请先核对远端实际状态，避免重复执行。</n-alert>
          <div class="actions">
            <n-button v-if="selected?.serverId || target?.serverId" size="small" secondary @click="emit('server', selected?.serverId || target?.serverId || '')">定位服务器</n-button>
            <n-button v-if="selected?.running && !selected.manual || hasApproval" size="small" secondary @click="emit('approvals')">处理审批</n-button>
          </div>
          <h3>操作与审计</h3>
          <n-alert v-if="error" type="error">暂时无法读取审计，请刷新重试。</n-alert>
          <p v-else-if="!records.length">{{ loading ? "正在读取…" : selected?.running ? "等待操作回执…" : "暂无关联审计，请稍后刷新或查看审计日志。" }}</p>
          <ol>
            <li v-for="entry in records" :key="entry.id">
              <div class="row"><strong>{{ actions[entry.action] ?? toolLabel({tool: entry.action}) }}</strong><time>{{ clock(entry.ts) }}</time></div>
              <p v-if="entry.serverName && entry.serverId !== selected?.serverId">{{ entry.serverName }}</p>
              <pre v-if="entry.detail">{{ entry.detail }}</pre>
              <div v-if="entry.action === 'ai_review'">{{ reviewOutcome(entry.outcome)?.label }}</div>
              <code>{{ entry.outcome }}</code>
              <n-button v-if="backupFor(entry)" type="primary" text size="small" @click="emit('openBackup', backupFor(entry))">查看关联备份</n-button>
            </li>
          </ol>
        </div>
        <n-empty v-else description="选择任务后查看审批、执行结果和备份" />
      </section>
    </div>
  </div>
</template>

<style scoped>
.tasks-page { height: 100%; min-height: 372px; }
.toolbar,.tabs,.row,header,.actions { display:flex; align-items:center; gap:10px; }
.toolbar,.row,header { justify-content:space-between; }
.tabs { padding:3px; border-radius:9px; background:var(--field); gap:2px; }
button { color:var(--muted); background:none; border:none; cursor:pointer; font:inherit; }
.tabs button { padding:5px 12px; border-radius:6px; white-space:nowrap; font-size:13px; }
button:hover { background:var(--surface-raised); color:var(--text); }
button[aria-pressed=true] { background:var(--accent-soft); color:var(--accent); }
.query { max-width:255px; }
.task-split { display:grid; grid-template-columns:minmax(278px,36%) minmax(0,1fr); gap:16px; flex:1; min-height:0; }
.panel { min-width:0; min-height:0; display:flex; flex-direction:column; background:var(--surface); border:1px solid var(--line); border-radius:var(--radius-panel); overflow:hidden; }
header { height:52px; padding:0 18px; flex:none; border-bottom:1px solid var(--line); }
header span, .row:last-child, p, time { color:var(--muted); font-size:13px; }
.scroll { overflow:auto; min-height:0; }
.task { display:grid; gap:8px; width:100%; padding:14px 17px; text-align:left; color:var(--text); border-bottom:1px solid var(--line-soft); }
.task[aria-pressed=true] { box-shadow:inset 3px 0 var(--accent); }
.target { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; flex:1; }
.mini-pipeline { display:inline-flex; align-items:center; gap:3px; flex:none; }
.mini-pipeline i { width:6px; height:6px; border-radius:50%; background:var(--line); }
.mini-pipeline .dot-passed { background:var(--success); }
.mini-pipeline .dot-running { background:var(--accent); }
.mini-pipeline .dot-warn { background:var(--warning); }
.mini-pipeline .dot-blocked, .mini-pipeline .dot-failed { background:var(--danger); }
.mini-pipeline .dot-skipped { background:transparent; border:1px dashed var(--muted); }
time { font-variant-numeric:tabular-nums; white-space:nowrap; }
.detail { padding:18px 20px; overflow-wrap:anywhere; }
.overview { font-size:18px; }
.actions { margin:14px 0; }
p { margin:7px 0; }
h3 { border-top:1px solid var(--line); padding-top:17px; font-size:14px; margin-top:18px; }
code,pre { font:12px/1.65 var(--mono); color:var(--muted); }
code { display:block; }
pre { white-space:pre-wrap; padding:10px 12px; border-radius:6px; background:var(--field); color:var(--emphasis); margin:8px 0; }
ol { list-style:none; margin:16px 0 0 6px; padding:0; border-left:1px solid var(--line); }
li { padding:0 0 22px 18px; position:relative; }
li::before { content:""; position:absolute; left:-5px; top:6px; width:9px; height:9px; border-radius:50%; background:var(--accent); box-shadow:0 0 0 4px var(--surface); }
li code { margin:5px 0; }
.n-empty { margin:66px auto; padding-inline:12px; }
</style>
