<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import { NButton, NEmpty, NIcon, NSelect, NSpin, useMessage } from "naive-ui";
import {
  ChevronForwardOutline, FlashOutline, GitNetworkOutline, JournalOutline, PulseOutline,
  RadioOutline, RefreshOutline, ShieldCheckmarkOutline,
} from "@vicons/ionicons5";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { healthApi, type HealthOverview } from "../api/health";
import { deskApi, directions, phases, symptomLabels, type Desk, type DeskHistory, type DeskTab, type Focus, type Preview, type Service } from "../api/workbench";
import type { Intent } from "../api/intent";
import { hint, name, relative, serverOptions, stale, time, title, tone } from "../components/desk/presentation";
import HealthWatch from "../components/HealthWatch.vue";
import GoalComposer from "../components/desk/GoalComposer.vue";
import RunReport from "../components/desk/RunReport.vue";
import IncidentBoard from "../components/desk/IncidentBoard.vue";
import TopologyBoard from "../components/desk/TopologyBoard.vue";
import RecoveryPreview from "../components/desk/RecoveryPreview.vue";
import ReceiptBoard from "../components/desk/ReceiptBoard.vue";
import DutyDialog from "../components/desk/DutyDialog.vue";
import "../components/desk/styles.css";

const props = defineProps<{ hostId?: string; landing?: {all:boolean} }>();
const emit = defineEmits<{ task: [id: string]; health: []; settings: []; servers: []; approvals: [] }>();
const message = useMessage();
const tabs = [
  { key: "investigate", title: "智能排查", icon: FlashOutline },
  { key: "incidents", title: "事件中心", icon: PulseOutline },
  { key: "topology", title: "应用拓扑", icon: GitNetworkOutline },
  { key: "receipts", title: "修复记录", icon: JournalOutline },
] as const;
const tab = ref<DeskTab>("investigate");
const snapshot = shallowRef<Desk>();
const filteredHistory = shallowRef<DeskHistory>();
const historyHost = ref<string | null>(null);
const data = computed(() => {
  if (!snapshot.value) return;
  if (!historyHost.value || !filteredHistory.value) return snapshot.value;
  return { ...snapshot.value, ...filteredHistory.value, clusters: [] };
});
const options = computed(() => data.value ? serverOptions(data.value) : []);
const open = computed(() => snapshot.value?.cases.filter(i => !i.resolvedAt) || []);
const attention = computed(() => open.value.filter(i => !i.acknowledgedAt));
const tabHost = ref<{ids: string[]; focus:Focus}>({ids:[],focus:"general"});
const events = ref<{ids:string[]; id?:string; today?:boolean; resolved?:boolean; all?:boolean}>({ids:[]});
const graph = ref<{serviceId?:string; app?:string; host?:string}>({});
const request = ref("");
const reportHost = ref("");
const report = computed(() => {
  const reports=data.value?.reports || [];
  return reports.find(r=>r.serverId===reportHost.value && (!request.value || r.requestId===request.value)) ?? reports[0];
});
const preview = shallowRef<Service>();
const dutyOpen = ref(false);
const watchData = shallowRef<HealthOverview>();
const working = ref(false);
const loading = ref(false);
const failed = ref(false);
const hasLoad = ref(false);
const now = ref(Date.now());
const forecasts = computed(() => (snapshot.value?.forecasts || []).filter(f => !stale(f.observedAt,now.value)));
const showAllForecasts = ref(false);
const root = ref<HTMLElement>();
let alive=true;
let sequence=0;
let timer:number|undefined;
let clock:number|undefined;
let releases:UnlistenFn[]=[];
const historyLabel = computed(() => ({ investigate:"最近报告", incidents:"事件历史", topology:"拓扑", receipts:"修复记录" })[tab.value]);

async function refresh() {
  const version=++sequence;
  if (!alive) return;
  loading.value=true;
  try {
    const overview=await deskApi.overview();
    const wanted=historyHost.value;
    const available=wanted && overview.hosts.some(h=>h.id===wanted);
    const recent=available ? await deskApi.history(wanted) : undefined;
    if (!alive || version!==sequence) return;
    filteredHistory.value=recent;
    if (wanted && !available) historyHost.value=null;
    snapshot.value=overview;
    failed.value=false;
    if (!hasLoad.value) {
      const initial=overview.hosts.find(h=>h.id===props.hostId);
      tabHost.value={ids:initial?[initial.id]:overview.hosts.length===1?[overview.hosts[0].id]:[],focus:"general"};
      if (initial) reportHost.value=initial.id;
      if (!initial && !props.landing && overview.active.some(a=>a.kind==="repair")) tab.value="receipts";
      hasLoad.value=true;
    }
  } catch {
    if (alive && version===sequence) {
      failed.value=true;
      snapshot.value=undefined;
      filteredHistory.value=undefined;
      preview.value=undefined;
      watchData.value=undefined;
    }
  } finally { if (alive && version===sequence) loading.value=false; }
}
function schedule() {
  if (!alive || timer!=null) return;
  timer=window.setTimeout(()=>{ timer=undefined; void refresh(); },220);
}
onMounted(() => {
  void refresh();
  clock=window.setInterval(()=>{ now.value=Date.now(); },1000);
  for (const event of ["workbench-updated","health-updated","approvals-updated"]) {
    void listen(event,schedule).then(off=>alive ? releases.push(off) : off()).catch(()=>{});
  }
});
onUnmounted(()=>{
  alive=false;
  sequence++;
  releases.forEach(off=>off());
  window.clearTimeout(timer);
  window.clearInterval(clock);
});
watch(historyHost,(host)=>{
  filteredHistory.value=undefined;
  request.value="";
  reportHost.value=host || "";
  void refresh();
});
function move(target:DeskTab) {
  historyHost.value=null;
  tab.value=target;
  void nextTick(()=>{ const viewport=root.value?.closest(".workbench-content"); if (viewport) viewport.scrollTop=0; });
}
function switchTab(target:DeskTab) {
  if (target==="incidents") events.value={ids:[]};
  if (target==="topology") graph.value={};
  move(target);
}
watch(()=>props.landing, landing=>{
  if (!landing) return;
  events.value={ids:[],all:landing.all};
  move("incidents");
}, {immediate:true});
function prefill(ids:string[],focus:Focus) {
  tabHost.value={ids:ids.slice(),focus};
  move("investigate");
  void nextTick(()=>root.value?.querySelector(".goal-composer")?.scrollIntoView({block:"nearest"}));
}
function eventDetail(id:string) {
  if (data.value?.cases.some(c=>c.id===id)) {
    events.value={ids:[],id};
    if (historyHost.value) tab.value="incidents"; else move("incidents");
  } else {message.info("当前历史中没有该事件，请在事件中心按主机查阅");}
}
function topology(id:string) {
  graph.value={serviceId:id};
  move("topology");
}
function openPreview(id:string) {
  const service=data.value?.services.find(s=>s.id===id);
  if (!service) return message.warning("服务已移除，请刷新");
  preview.value=service;
}
async function run(ids:string[],focus:Focus,model:boolean) {
  if (working.value) return;
  if (!ids.length || ids.length>8) return message.warning("请选择 1 至 8 台服务器");
  if (tab.value!=="investigate") prefill(ids,focus);
  working.value=true;
  historyHost.value=null;
  try {
    const result=await deskApi.run(ids,focus,model);
    if (!alive) return;
    const selected=result.reports.find(r=>r.response.length) || result.reports[0];
    if (selected) {request.value=selected.requestId; reportHost.value=selected.serverId;}
    if (result.skipped.length) message.warning(result.skipped.length + " 台因授权或基线变化未完成，请重新核对");
    else if (result.reports.some(r=>r.planner==="fallback" || r.synthesis==="fallback")) message.warning("部分研判未得到有效排序，已沿用本机规则");
    else message.success("已完成 " + result.reports.length + " 台主机排查");
  } catch(e) { if (alive) message.warning(String(e)); }
  finally {
    if (alive) {
      working.value=false;
      await refresh();
      if (tab.value==="investigate") void nextTick(()=>root.value?.querySelector(".ops-results")?.scrollIntoView({block:"nearest"}));
    }
  }
}
function submit(intent:Intent,model:boolean) {
  switch (intent.target) {
    case "investigate": return run(intent.ids,intent.focus,model);
    case "incidents": events.value={ids:intent.explicit?intent.ids:[],today:intent.today,resolved:intent.resolved}; move("incidents"); break;
    case "topology": graph.value={serviceId:intent.service?.id,app:intent.application,host:intent.ids[0]}; move("topology");break;
    case "receipts": move("receipts");break;
    case "preview": if (intent.service) openPreview(intent.service.id); else {graph.value={host:intent.ids[0]};move("topology");} break;
    case "duty": dutyOpen.value=true;break;
  }
}
async function apply(plan:Preview) {
  preview.value=undefined;
  move("receipts");
  try {
    const receipt=await deskApi.apply(plan);
    if (alive) {
      if (receipt.phase==="recovered") message.success(phases[receipt.phase]);
      else message.warning(phases[receipt.phase]);
    }
  } catch(e) {if (alive) message.error(String(e));}
  finally { if (alive) await refresh(); }
}
async function cancel(id:string) {
  try {await deskApi.cancel(id);}
  catch(e) {message.warning(String(e));}
  schedule();
}
async function chooseWatch() {
  try {watchData.value=await healthApi.overview(); dutyOpen.value=false;}
  catch(e) {message.error(String(e));}
}
async function watched() {
  watchData.value=undefined;
  await refresh();
  if (snapshot.value?.watchTicket) dutyOpen.value=true;
}
</script>

<template>
  <div ref="root" class="ops-workspace">
    <div v-if="!data" class="ops-empty">
      <n-empty v-if="failed" description="暂时无法读取工作台。请核对保险库和本机存储。">
        <template #extra><n-button :loading="loading" @click="refresh">重试</n-button></template>
      </n-empty>
      <n-spin v-else description="正在读取本机记录" />
    </div>
    <template v-else>
      <header class="ops-toolbar">
        <nav aria-label="工作台页面">
          <button v-for="item in tabs" :key="item.key" :aria-current="item.key===tab?'page':undefined"
            @click="switchTab(item.key)">
            <n-icon :component="item.icon" size="16" />{{ item.title }}
            <span v-if="item.key==='incidents' && open.length" class="ops-counter">{{ open.length }}</span>
          </button>
        </nav>
        <div class="ops-row">
          <n-button size="small" :type="data.duty?'success':'default'" @click="dutyOpen=true">
            <template #icon><n-icon :component="RadioOutline" /></template>{{ data.duty ? '增强值守中' : '增强值守' }}
          </n-button>
          <n-button quaternary circle size="small" title="刷新本机记录" aria-label="刷新工作台" :loading="loading" @click="refresh">
            <template #icon><n-icon :component="RefreshOutline" /></template>
          </n-button>
        </div>
      </header>
      <div v-if="!data.enabled || !data.hosts.length" class="ops-panel ops-empty">
        <n-icon :component="ShieldCheckmarkOutline" size="36" />
        <h2>{{ !data.enabled ? "AI 接入已暂停" : "还没有可排查的主机" }}</h2>
        <p>仅处理允许 AI 访问、且未设为严格审批的 Linux 主机。默认不自动调用模型，不自动修改服务器。</p>
        <n-button type="primary" @click="!data.enabled ? emit('settings') : emit('servers')">{{ !data.enabled ? '检查安全设置' : '管理服务器' }}</n-button>
      </div>
      <template v-else>
        <div v-if="data.providerChanged" class="ops-alert">
          研判模型已变化，后台只进行本地排查。<button class="ops-link" @click="dutyOpen=true">核对授权</button>
        </div>
        <div v-for="job in data.active" :key="job.id" role="status" class="ops-progress ops-row">
          <n-spin :size="16" />
          <span class="ops-flex">{{ job.stage }} · {{ job.servers.length }} 台</span>
          <n-button v-if="job.kind==='repair' && data.receipts.some(r=>r.phase==='awaitingApproval' && job.servers.includes(r.serverId))"
            type="primary" size="small" @click="emit('approvals')">前往审批</n-button>
          <n-button v-if="job.cancellable" size="small" @click="cancel(job.id)">停止排查</n-button>
        </div>
        <GoalComposer v-if="tab==='investigate'" :initial="tabHost" :data="data" :busy="working" @submit="submit" @settings="emit('settings')" />
        <section v-if="tab==='investigate' && forecasts.length" class="ops-forecast" aria-label="容量预警">
          <div v-for="f in forecasts.slice(0,showAllForecasts ? undefined : 1)" :key="f.serverId+f.symptom" class="ops-row">
            <n-icon :component="PulseOutline" size="19" class="ops-warning" />
            <div class="ops-flex">
              <b class="ops-truncate">{{ name(data,f.serverId) }} · {{ symptomLabels[f.symptom] }}已用 {{ f.current }}%</b>
              <div class="ops-caption">{{ f.spanMinutes }} 分钟内 {{ f.points }} 次采样共升 {{ f.gain }} 个百分点。按此速度线性估算，约 {{ time(f.observedAt+f.minutesToCritical*60000).slice(0,11) }} 达到 95%。</div>
            </div>
            <button class="ops-link" @click="prefill([f.serverId],'storage')">排查容量 ›</button>
          </div>
          <button v-if="forecasts.length>1" class="ops-link" @click="showAllForecasts=!showAllForecasts">
            {{ showAllForecasts ? '收起' : '查看全部 '+forecasts.length+' 项容量预警' }}
          </button>
        </section>
        <div v-if="tab==='investigate' && open.length" class="ops-attention">
          <div class="ops-row">
            <strong>待关注</strong><span class="ops-caption">{{ open.length }} 项未恢复 · {{ attention.length }} 项未确认</span>
            <span class="ops-flex"></span>
            <button class="ops-link" @click="switchTab('incidents')">全部事件 <n-icon :component="ChevronForwardOutline" /></button>
          </div>
          <div class="ops-attention-list">
            <button v-for="item in open.slice(0,3)" :key="item.id" class="ops-record" @click="eventDetail(item.id)">
              <div class="ops-row"><span class="ops-truncate">{{ name(data,item.serverId) }}</span><small :class="'ops-'+tone(item,now)">{{ hint(item,now) }}</small></div>
              <b class="ops-truncate">{{ title(data,item) }}</b>
              <span class="ops-caption">{{ relative(item.lastAt,now) }} · {{ item.memory.previous ? '历史复发 '+item.memory.previous+' 次' : item.observations + ' 次有效观测' }}</span>
              <span v-if="open.length===1" class="ops-accent">查看事件 ›</span>
            </button>
          </div>
        </div>
        <div v-if="tab!=='topology'" class="ops-row ops-history-header">
          <h3 class="ops-heading">{{ historyLabel }}</h3><span class="ops-flex"></span>
          <n-select v-model:value="historyHost" :options="options" placeholder="全部主机的近期记录" aria-label="历史主机"
            clearable filterable size="small" style="width:220px" />
        </div>
        <template v-if="tab==='investigate'">
          <div v-if="report" class="ops-split ops-results">
            <div class="ops-index" aria-label="报告列表">
              <button v-for="r in data.reports" :key="r.serverId+r.requestId" type="button" class="ops-record"
                :aria-current="r.requestId===report.requestId && r.serverId===report.serverId?'true':undefined"
                @click="request=r.requestId; reportHost=r.serverId">
                <div class="ops-row"><b class="ops-truncate">{{ name(data,r.serverId) }}</b>
                  <small v-if="r.response.length" class="ops-warning">{{ r.response.length }} 项事件</small>
                  <small v-else-if="r.partial" class="ops-muted">待核实</small>
                  <small v-else-if="r.findings?.length || r.evidence.some(e=>e.noteworthy)" class="ops-warning">需关注</small>
                  <small v-else class="ops-success">已完成</small></div>
                <span>{{ directions[r.focus] }} · {{ r.evidence.length }} 步</span>
                <span class="ops-caption">{{ time(r.at) }}</span>
              </button>
            </div>
            <RunReport :key="report.requestId+report.serverId" :data="data" :report="report" :now="now" @task="emit('task',$event)"
              @verify="id=>run([id],'verify',false)" @incident="eventDetail" @topology="topology" @preview="openPreview" />
          </div>
          <div v-else class="ops-panel ops-first">
            <div class="ops-row"><n-icon :component="PulseOutline" size="23" class="ops-accent"/>
              <div class="ops-flex"><b>选择一台主机，开始第一次排查</b><p class="ops-caption">先读取负载、内存、磁盘等六项基线，再根据证据追加检查。</p></div>
              <button class="ops-link" @click="emit('health')">查看运维中心 ›</button>
            </div>
            <div class="ops-row"><n-icon :component="GitNetworkOutline" size="23" class="ops-accent"/>
              <div class="ops-flex"><b>把应用和上游依赖关联起来</b><p class="ops-caption">登记服务单元或端口，定位异常时可同时查看可能受影响的业务。</p></div>
              <button class="ops-link" @click="switchTab('topology')">管理服务 ›</button>
            </div>
          </div>
        </template>
        <IncidentBoard v-else-if="tab==='incidents'" :data="data" :now="now" :filter="events" @refresh="refresh" @task="emit('task',$event)" @investigate="prefill" @topology="topology" />
        <TopologyBoard v-else-if="tab==='topology'" :data="data" :now="now" :filter="graph" @refresh="refresh" @preview="openPreview" @investigate="prefill" />
        <ReceiptBoard v-else :data="data" @approvals="emit('approvals')" @task="emit('task',$event)" @verify="id=>run([id],'verify',false)" @topology="topology" />
      </template>
      <RecoveryPreview v-if="preview" :service="preview" :data="data" :now="now" @close="preview=undefined" @refresh="refresh" @apply="apply" />
      <DutyDialog v-if="dutyOpen" :data="data" @close="dutyOpen=false" @saved="dutyOpen=false;refresh()" @configure="chooseWatch" @settings="emit('settings')" />
      <HealthWatch v-if="watchData" :overview="watchData" @close="watchData=undefined" @saved="watched" />
    </template>
  </div>
</template>
