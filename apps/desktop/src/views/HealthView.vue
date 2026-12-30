<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import { NButton, NEmpty, NIcon, NInput, NSelect, NSpin, useMessage } from "naive-ui";
import { ChevronForwardOutline, RadioOutline, RefreshOutline, ScanOutline, SearchOutline, ServerOutline, TimeOutline } from "@vicons/ionicons5";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { eligible, healthApi, healthLabels, type HealthOverview, type HealthServer } from "../api/health";
import { useSpatialStore } from "../stores/spatial";
import type { GridHealthInfo } from "../components/ServerOpticalGrid.vue";
import HealthReport from "../components/HealthReport.vue";
import HealthWatch from "../components/HealthWatch.vue";

const emit = defineEmits<{ server: [id?: string]; task: [id: string]; settings: []; investigate: [id: string] }>();
const spatial = useSpatialStore();
const message = useMessage();
const overview = shallowRef<HealthOverview>();
const error = ref(false);
const loading = ref(false);
const fetchedAt = ref(Date.now());
const showWatch = ref(false);
const query = ref("");
const group = ref<string | null>(null);
const selectedId = ref("");
const list = ref<HTMLElement>();
const detail = ref<HTMLElement>();
const run = shallowRef<Map<string, number | undefined>>();
const lastRun = ref("");
const scope = ref<Scope>("all");
const filters = [
  { key: "all", label: "全部", tone: "plain" },
  { key: "alert", label: "异常", tone: "critical" },
  { key: "uncertain", label: "待核实", tone: "partial" },
  { key: "recovered", label: "已恢复", tone: "recovered" },
  { key: "normal", label: "正常", tone: "healthy" },
  { key: "unchecked", label: "未巡检", tone: "plain" },
  { key: "excluded", label: "受限", tone: "muted" },
] as const;
type Scope = (typeof filters)[number]["key"];
const changes = {
  first: "首次巡检", stable: "与上次同级", new: "新增异常", worse: "异常加重",
  improved: "已有改善", recovered: "复查已恢复", unverified: "未验证恢复",
};
const sources = { manual: "手动巡检", watch: "自动值守", mcp: "MCP" };

function classify(row: HealthServer): Scope {
  if (!eligible(row) || (!overview.value?.enabled && !row.latest)) return "excluded";
  if (!row.latest) return "unchecked";
  switch (row.latest.level) {
    case "critical": case "warning": return "alert";
    case "healthy": return row.latest.change === "recovered" ? "recovered" : "normal";
    default: return "uncertain";
  }
}

function priority(row: HealthServer) {
  const order = { all: 0, alert: 1, uncertain: 2, recovered: 3, unchecked: 4, normal: 5, excluded: 6 };
  return eligible(row) && row.latest?.level === "critical" ? 0 : order[classify(row)];
}

function level(row: HealthServer) {
  if (!eligible(row)) return row.strict ? "严格分组" : "未授权";
  if (!overview.value?.enabled && !row.latest) return "已暂停";
  return row.latest ? healthLabels[row.latest.level] : "未巡检";
}

function status(row: HealthServer) {
  if (!eligible(row)) return "未纳入巡检";
  if (!overview.value?.enabled && !row.latest) return "巡检记录暂不可用";
  if (!row.latest) return "暂无采样";
  return row.latest.signals[0]?.title || changes[row.latest.change];
}

function age(at: number) {
  const minutes = Math.floor((fetchedAt.value - at) / 60000);
  if (minutes < 0) return "时钟异常";
  if (minutes < 1) return "刚刚";
  if (minutes < 60) return minutes + " 分前";
  if (minutes < 1440) return Math.floor(minutes / 60) + " 小时前";
  return Math.floor(minutes / 1440) + " 天前";
}

// 与 MCP 待办摘要使用相同的有效期，不把旧的正常或恢复记录当成当前状态。
function stale(at: number) {
  return at > fetchedAt.value || fetchedAt.value - at >= 15 * 60000;
}

const rows = computed(() => overview.value?.servers ?? []);
const watched = computed(() => rows.value.filter(row => row.watch).length);
const groups = computed(() => [...new Set(rows.value.map(row => row.group || ""))]
  .map(value => ({ label: value || "未分组", value })));
const filtered = computed(() => rows.value.filter(row =>
  (group.value == null || group.value === (row.group || "")) &&
  row.name.toLowerCase().includes(query.value.trim().toLowerCase())));
const tabs = computed(() => filters.map(f => ({
  ...f, count: f.key === "all" ? filtered.value.length : filtered.value.filter(row => classify(row) === f.key).length,
})));
const visible = computed(() => filtered.value.filter(row => scope.value === "all" || classify(row) === scope.value)
  .sort((a, b) => priority(a) - priority(b) || (b.latest?.at || 0) - (a.latest?.at || 0)));
const selected = computed(() => visible.value.find(row => row.id === selectedId.value));
const targets = computed(() => overview.value?.enabled ? visible.value.filter(row => eligible(row) && !row.running) : []);
const checkLabel = computed(() => scope.value === "alert" ? "复查异常" : "一键巡检");
const completed = computed(() => {
  const ids = run.value;
  return ids ? rows.value.filter(row => ids.has(row.id) && ids.get(row.id) !== row.latest?.id).length : 0;
});

function active(row: HealthServer) {
  return row.running || (run.value?.has(row.id) && run.value.get(row.id) === row.latest?.id);
}

let selectionVersion = 0;
watch([query, group, scope], () => {
  ++selectionVersion;
  selectedId.value = visible.value[0]?.id || "";
  if (list.value) list.value.scrollTop = 0;
});
watch(visible, items => {
  if (!items.some(row => row.id === selectedId.value)) selectedId.value = items[0]?.id || "";
});
watch(selectedId, () => { if (detail.value) detail.value.scrollTop = 0; });

let disposed = false;
let version = 0;
let unlisten: UnlistenFn | undefined;
let debounce: number | undefined;
let polling: number | undefined;

async function refresh() {
  const ticket = ++version;
  loading.value = true;
  try {
    const data = await healthApi.overview();
    if (disposed || ticket !== version) return;
    overview.value = data;
    fetchedAt.value = Date.now();
    error.value = false;
    const map: Record<string, GridHealthInfo> = {};
    for (const s of data.servers) {
      const latest = s.latest;
      if (!latest) continue;
      const load = latest.metrics.load;
      const memory = latest.metrics.memory;
      const disk = latest.metrics.disk;
      map[s.id] = {
        highLoad: latest.level === "critical" || (load != null && load >= 80) || (memory != null && memory >= 85) || (disk != null && disk >= 90),
        level: latest.level,
        load,
        memory,
        disk,
      };
    }
    spatial.mergeHealthMap(map);
    if (!groups.value.some(o => o.value === group.value)) group.value = null;
  } catch {
    if (disposed || ticket !== version) return;
    // 无法确定权限时不保留上次的主机信息和操作入口。
    overview.value = undefined;
    showWatch.value = false;
    error.value = true;
  } finally {
    if (ticket === version) loading.value = false;
  }
}

function onUpdated() {
  if (disposed || debounce != null) return;
  debounce = window.setTimeout(() => {
    debounce = undefined;
    if (loading.value) onUpdated();
    else void refresh();
  }, 250);
}

onMounted(() => {
  void refresh();
  void listen("health-updated", onUpdated).then(stop => {
    if (disposed) stop();
    else unlisten = stop;
  }).catch(() => {});
  // 仅重读本地记录。切换页面、锁屏和销毁窗口均停止轮询。
  polling = window.setInterval(() => { if (!loading.value) void refresh(); }, 30000);
});
onUnmounted(() => {
  disposed = true;
  unlisten?.();
  window.clearTimeout(debounce);
  window.clearInterval(polling);
});

async function check(one?: HealthServer) {
  if (!overview.value?.enabled || run.value) return;
  const selection = selectionVersion;
  const selected = one ? [one] : targets.value;
  const ids = selected.filter(row => eligible(row) && !row.running).map(row => row.id);
  if (!ids.length) return;
  const before = new Map(selected.map(row => [row.id, row.latest?.id]));
  run.value = before;
  lastRun.value = "";
  let aborted = false;
  try {
    for (let i = 0; i < ids.length; i += 20) {
      if (disposed) return;
      // 权限变化时由后端再次校验，分批之间也不继续调度已撤销的目标。
      const batch = ids.slice(i, i + 20);
      const allowed = new Set(rows.value.filter(eligible).map(row => row.id));
      if (!overview.value?.enabled || batch.some(id => !allowed.has(id))) { aborted = true; break; }
      await healthApi.check(batch);
    }
  } catch {
    aborted = true;
  } finally {
    if (!disposed) {
      await refresh();
      run.value = undefined;
    }
  }
  if (disposed || !overview.value) return;
  const done = rows.value.filter(row => before.has(row.id) && before.get(row.id) !== row.latest?.id);
  const recovered = done.filter(row => classify(row) === "recovered").length;
  const alerts = done.filter(row => classify(row) === "alert").length;
  const unknown = done.filter(row => classify(row) === "uncertain").length;
  lastRun.value = [
    "本轮更新 " + done.length + "/" + ids.length + " 台", recovered && recovered + " 台已恢复",
    alerts && alerts + " 台异常", unknown && unknown + " 台待核实",
  ].filter(Boolean).join(" · ");
  if (aborted || done.length < ids.length) message.warning("部分主机未取得新记录，请刷新并核对权限和连接");
  if (one && selection === selectionVersion && !visible.value.some(row => row.id === one.id)) {
    scope.value = "all";
    await nextTick();
    if (disposed) return;
    selectedId.value = one.id;
    await nextTick();
    list.value?.querySelector("[aria-pressed=true]")?.scrollIntoView({ block: "nearest" });
  }
}

function reset() {
  query.value = "";
  group.value = null;
  scope.value = "all";
}
</script>

<template>
  <div class="health-page">
    <div v-if="!overview" class="empty" role="status">
      <n-spin v-if="!error" description="正在读取巡检记录…" />
      <n-empty v-else description="暂时无法读取巡检记录">
        <template #extra><n-button :loading="loading" @click="refresh">重试</n-button></template>
      </n-empty>
    </div>
    <template v-else>
      <div class="health-toolbar">
        <n-select v-model:value="group" class="health-group" clearable filterable placeholder="全部分组"
          :options="groups" :disabled="!rows.length" />
        <n-input v-model:value="query" clearable placeholder="搜索主机" class="search" :disabled="!rows.length">
          <template #prefix><n-icon :component="SearchOutline" /></template>
        </n-input>
        <n-button quaternary circle aria-label="刷新巡检记录" title="刷新本地巡检记录" :loading="loading" @click="refresh">
          <template #icon><n-icon :component="RefreshOutline" /></template>
        </n-button>
        <n-button aria-label="值守设置" :class="{ watching: watched }" :disabled="!rows.length" @click="showWatch = true">
          <template #icon><n-icon :component="RadioOutline" /></template>
          {{ watched ? "值守 " + watched + " 台 · " + overview.intervalMinutes + " 分钟" : "值守设置" }}
        </n-button>
        <n-button type="primary" :aria-label="checkLabel" :disabled="!overview.enabled || !targets.length || !!run"
          :loading="!!run" title="仅巡检当前筛选中允许 AI 且不在严格分组的空闲主机" @click="check()">
          <template #icon><n-icon :component="ScanOutline" /></template>
          {{ run ? "巡检中 " + completed + "/" + run.size : checkLabel + " · " + targets.length + " 台" }}
        </n-button>
      </div>

      <div v-if="!overview.enabled" class="notice" role="status">
        AI 接入已关闭或不可用，巡检与值守已暂停。
        <n-button size="small" type="primary" text @click="emit('settings')">查看设置</n-button>
      </div>

      <div v-if="!rows.length" class="empty">
        <n-icon :component="ServerOutline" size="42" />
        <h2>先添加一台 Linux 主机</h2>
        <p>为主机开启 AI 权限后，就能巡检负载、内存、磁盘和服务状态。</p>
        <n-button type="primary" @click="emit('server')">前往服务器</n-button>
      </div>
      <template v-else>
        <div class="filters" role="group" aria-label="按巡检状态筛选">
          <button v-for="tab in tabs" :key="tab.key" class="health-filter" :class="tab.count > 0 && tab.tone"
            :aria-pressed="scope === tab.key" @click="scope = tab.key">
            <strong>{{ tab.count }}</strong>
            {{ tab.label }}
          </button>
        </div>
        <div v-if="!visible.length" class="empty">
          <n-empty :description="scope === 'alert' && filtered.length ? '当前范围没有已发现的异常' : '当前筛选没有主机'">
            <template #extra><n-button size="small" @click="reset">查看全部主机</n-button></template>
          </n-empty>
        </div>
        <div v-else class="split">
          <section class="panel queue" aria-label="巡检队列">
            <div class="queue-label">主机 · {{ visible.length }} 台 <span>异常优先</span></div>
            <div ref="list" class="scroll">
              <button v-for="row in visible" :key="row.id" class="health-server" :aria-pressed="row.id === selectedId"
                :class="eligible(row) && row.latest?.level" @click="selectionVersion++; selectedId = row.id">
                <span class="dot" />
                <b :title="row.name">{{ row.name }}</b>
                <span class="level">{{ active(row) ? "巡检中" : level(row) }}</span>
                <span class="summary"><n-icon v-if="row.watch" :component="RadioOutline" class="radio" aria-label="值守中" />{{ status(row) }}</span>
                <small v-if="eligible(row) && row.latest">{{ age(row.latest.at) }}</small>
              </button>
            </div>
          </section>

          <section v-if="selected" ref="detail" class="panel health-detail" aria-label="巡检详情">
            <header>
              <div class="server">
                <button class="server-link" title="打开服务器详情" @click="emit('server', selected.id)">
                  <span>{{ selected.name }}</span><n-icon :component="ChevronForwardOutline" size="16" />
                </button>
                <div class="meta">
                  <span>{{ selected.group || "未分组" }}</span>
                  <template v-if="eligible(selected) && selected.latest">
                    <span>{{ sources[selected.latest.source] }}</span>
                    <time>{{ new Date(selected.latest.at).toLocaleString("zh-CN", { hour12: false }) }}</time>
                  </template>
                </div>
              </div>
              <div v-if="eligible(selected)" class="detail-actions">
              <n-button v-if="selected.latest" size="small"
                :disabled="!overview.enabled || !!run || selected.running" :loading="active(selected)" @click="check(selected)">
                <template #icon><n-icon :component="RefreshOutline" /></template>单机复查
              </n-button>
              <n-button size="small" type="primary" secondary :disabled="!overview.enabled" @click="emit('investigate',selected.id)">深入排查</n-button>
              </div>
            </header>

            <div v-if="!eligible(selected)" class="empty">
              <h2>{{ level(selected) }}</h2>
              <p v-if="!selected.allowAi">当前主机未允许 AI 操作，已排除在巡检与值守之外。</p>
              <p v-else>严格分组不参加巡检与值守。请通过 MCP 的 <code>server_status</code> 申请人工审批。</p>
              <n-button @click="emit('server', selected.id)">查看服务器</n-button>
            </div>
            <template v-else-if="selected.latest">
              <p v-if="stale(selected.latest.at)" class="stale">
                {{ selected.latest.at > fetchedAt ? "采样时间晚于本机时间" : "这条记录采集于 " + age(selected.latest.at) }}，请先复查再判断当前状态。
              </p>
              <HealthReport :key="selected.id + '/' + selected.latest.id" :server="selected" :sample="selected.latest"
                :model-ready="overview.modelReady" :disabled="!overview.enabled || !!active(selected)"
                @task="emit('task', $event)" @settings="emit('settings')">
                <template #status>
                  <div class="finding" :class="selected.latest.level">
                    <strong>{{ level(selected) }}</strong>
                    {{ changes[selected.latest.change] }}
                  </div>
                </template>
              </HealthReport>
            </template>
            <div v-else-if="!overview.enabled" class="empty">
              <h2>巡检已暂停</h2>
              <p>请在设置中检查 AI 接入状态。恢复后可查看已有的巡检记录。</p>
            </div>
            <div v-else class="empty">
              <div class="dial" :class="{ scanning: active(selected) }">
                <svg viewBox="0 0 120 72" fill="none" stroke="currentColor" aria-hidden="true">
                  <circle cx="60" cy="36" r="33" stroke-dasharray="2 4" opacity=".6" />
                  <circle cx="60" cy="36" r="24" fill="var(--accent-soft)" stroke="none" />
                  <path d="M8 36H42L50 28L57 50L65 20L70 36H108" stroke-width="2" stroke-linejoin="round" />
                  <circle cx="108" cy="36" r="3" fill="currentColor" />
                </svg>
              </div>
              <h2>{{ active(selected) ? "正在采集指标" : "还没有巡检记录" }}</h2>
              <p>通过 SSH 只读采集 Linux 主机的六项指标。首次记录作为对照，复查时显示变化。</p>
              <n-button :disabled="!overview.enabled || !!run || selected.running" :loading="active(selected)"
                secondary type="primary" @click="check(selected)">巡检这台主机</n-button>
            </div>
          </section>
        </div>
        <div class="foot" role="status">
          <n-icon :component="TimeOutline" size="15" />
          {{ run ? "正在只读巡检，离开页面后不再启动后续批次" : lastRun || "仅在手动巡检、值守或 MCP 请求时采样，页面刷新只读取本地记录" }}
        </div>
      </template>

      <HealthWatch v-if="showWatch" :overview="overview" @close="showWatch = false" @saved="showWatch = false; refresh()" />
    </template>
  </div>
</template>

<style scoped>
.health-page { display:flex; flex-direction:column; min-height:440px; height:100%; gap:14px; }
.health-toolbar, .notice, .foot, .meta, .finding, .server-link { display:flex; align-items:center; gap:9px; }
.health-group { width:clamp(135px,16vw,200px); }
.search { width:auto; flex:1; min-width:120px; max-width:300px; margin-right:auto; }
.watching { color:var(--success); }
.notice { color:var(--warning); padding:8px 12px; border-radius:7px; background:#493621; font-size:13px; }
.filters { display:flex; border-block:1px solid var(--line); padding-block:8px; }
.health-filter, .health-server, .server-link { appearance:none; border:none; cursor:pointer; background:none; color:inherit; }
.critical { --tone:var(--danger); }
.warning { --tone:var(--warning); }
.partial, .unknown { --tone:var(--warning); }
.healthy, .recovered { --tone:var(--success); }
.health-filter {
  position:relative; display:flex; flex:1; justify-content:center; align-items:center; gap:9px; min-width:0;
  padding:7px 2px; color:var(--muted); font-size:13px; border-radius:7px;
}
.health-filter strong { font-size:20px; line-height:26px; color:var(--tone,var(--emphasis)); font-variant-numeric:tabular-nums; }
.health-filter:hover, .health-server:hover { background:var(--surface-raised); }
.health-filter[aria-pressed=true], .health-server[aria-pressed=true] { color:var(--accent); background:var(--accent-soft); }
.health-filter[aria-pressed=true] strong { color:var(--tone,var(--accent)); }
.split { display:grid; grid-template-columns:clamp(232px,30%,342px) minmax(0,1fr); gap:14px; flex:1; min-height:300px; }
.panel { min-width:0; overflow:auto; border:1px solid var(--line); border-radius:var(--radius-panel); background:var(--surface); }
.queue { display:flex; flex-direction:column; overflow:hidden; }
.queue-label { display:flex; justify-content:space-between; font-size:12px; color:var(--muted); padding:10px 15px; border-bottom:1px solid var(--line); }
.scroll { overflow:auto; }
.health-server {
  display:grid; width:100%; grid-template-columns:8px minmax(0,1fr) auto; align-items:center;
  gap:4px 10px; padding:12px 15px; text-align:left; border-bottom:1px solid var(--line-soft);
}
.health-server[aria-pressed=true] { box-shadow:inset 3px 0 var(--accent); }
.dot { border-radius:50%; width:7px; height:7px; background:var(--tone,var(--muted)); }
.health-server b, .summary, .server-link span { white-space:nowrap; overflow:hidden; text-overflow:ellipsis; }
.health-server b { font-weight:560; }
.summary { grid-column:2; color:var(--muted); font-size:12px; }
.level { font-size:12px; color:var(--tone,var(--muted)); }
.radio { margin-right:4px; color:var(--accent); vertical-align:-1px; }
.health-server small { color:var(--muted); text-align:right; font-size:12px; }
.health-detail { padding:18px 20px; }
.detail-actions { display:flex; flex-wrap:wrap; justify-content:flex-end; gap:6px; }
header { display:flex; gap:12px; justify-content:space-between; align-items:flex-start; }
.server { min-width:0; }
.server-link { padding:0; max-width:100%; font-size:18px; font-weight:640; gap:4px; }
.server-link:hover { color:var(--accent); }
.server-link .n-icon { flex:none; color:var(--accent); }
.meta, .foot { font-size:12px; color:var(--muted); }
.meta { margin-top:3px; gap:2px 10px; flex-wrap:wrap; overflow-wrap:anywhere; }
.finding { margin-right:auto; color:var(--emphasis); font-size:13px; }
.finding strong { border:1px solid var(--tone); border-radius:5px; font-size:12px; font-weight:550; padding:1px 7px; color:var(--tone); }
.foot { gap:5px; }
.empty { flex:1; display:flex; align-items:center; justify-content:center; flex-direction:column; color:var(--muted); text-align:center; padding:20px; }
.health-detail > .empty { min-height:calc(100% - 56px); }
.dial { width:124px; color:var(--accent); }
.scanning { animation:pulse 1s alternate infinite; }
@keyframes pulse { to { opacity:.45; } }
h2 { margin:8px 0; font-size:16px; color:var(--text); }
p { margin:0 0 18px; font-size:13px; line-height:1.75; max-width:330px; }
p.stale { color:var(--warning); margin:8px 0 0; max-width:none; }
@media (max-height:680px) {
  .health-page { gap:9px; }
  .filters { padding-block:5px; }
  .health-filter { padding-block:4px; }
  .health-detail { padding:12px 15px; }
  .health-server { padding-block:9px; }
  .empty { padding:10px; }
}
@media (max-width:820px) {
  .health-toolbar, .filters { flex-wrap:wrap; }
  .health-filter { min-width:78px; }
  .split { grid-template-columns:minmax(0,1fr); grid-template-rows:190px auto; flex:none; }
}
</style>
