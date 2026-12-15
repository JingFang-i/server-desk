<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { NButton, NEmpty, NInput, NSelect, useMessage } from "naive-ui";
import { causes, treatments, transitions, symptomLabels, deskApi, type Desk, type Incident, type Lesson, type Focus } from "../../api/workbench";
import { hint, tone, name, relative, time, title, lessonText } from "./presentation";

const props = defineProps<{ data: Desk; now: number; filter: { ids: string[]; id?: string; today?: boolean; resolved?: boolean; all?: boolean } }>();
const emit = defineEmits<{ refresh: []; task: [id: string]; investigate: [ids: string[], focus: Focus]; topology: [id: string] }>();
const msg = useMessage();
const selected = ref("");
const busy = ref(false);
const search = ref("");
const scope = ref<"open" | "resolved" | "all">("open");
const limitHosts = ref<string[]>([]);
const cluster = ref<string[]>([]);
const today = ref(false);
const cause = ref<Lesson["cause"]>("unknown");
const treatment = ref<Lesson["treatment"]>("other");
const tabs = [{ key:"open", title:"待处理" }, { key:"resolved",title:"已恢复" }, { key:"all",title:"全部" }] as const;
const options = (values: Record<string,string>) => Object.entries(values).map(([value,label]) => ({ value,label }));
const causeOptions = options(causes);
const treatmentOptions = options(treatments);

function reset() {
  search.value = ""; limitHosts.value = []; cluster.value = []; today.value = false;
}
watch(() => props.filter, f => {
  reset();
  limitHosts.value = f.ids;
  selected.value = f.id || "";
  today.value = Boolean(f.today);
  scope.value = f.resolved ? "resolved" : f.id || f.today || f.all ? "all" : "open";
}, { immediate:true });
const cases = computed(() => {
  const from = new Date(props.now).setHours(0,0,0,0);
  return props.data.cases.filter(item => {
    if (scope.value === "open" && item.resolvedAt || scope.value === "resolved" && !item.resolvedAt) return false;
    if (today.value && item.lastAt < from) return false;
    if (limitHosts.value.length && !limitHosts.value.includes(item.serverId)) return false;
    if (cluster.value.length && !cluster.value.includes(item.id)) return false;
    const text = [name(props.data,item.serverId),title(props.data,item),symptomLabels[item.symptom],item.lesson && lessonText(item.lesson)].join(" ");
    return text.toLowerCase().includes(search.value.trim().toLowerCase());
  });
});
const current = computed(() => cases.value.find(item => item.id === selected.value) ?? cases.value[0]);
watch(() => [current.value?.id, current.value?.lesson?.cause, current.value?.lesson?.treatment], (value, old) => {
  if (old && value.every((v,i) => v === old[i])) return;
  cause.value = current.value?.lesson?.cause ?? "unknown";
  treatment.value = current.value?.lesson?.treatment ?? "other";
}, { immediate:true });
function direction(item: Incident): Focus {
  if (item.resolvedAt) return "verify";
  if (["inodes","disk"].includes(item.symptom)) return "storage";
  if (["swap","memory"].includes(item.symptom)) return "memory";
  if (["failed","service"].includes(item.symptom)) return "services";
  return item.symptom === "load" ? "cpu" : "general";
}
function valueOf(item: Incident, n: number | null) {
  return n == null ? "" : n + (item.symptom === "failed" ? " 个" : "%");
}
async function annotate(incident: Incident, lesson: Lesson | null) {
  busy.value = true;
  try {
    await deskApi.annotate(incident,lesson);
    msg.success(lesson ? "复盘已保存，下次同类事件会引用此经验" : "已确认知悉，检测到升级时会再次提醒");
    emit("refresh");
  } catch (e) { msg.error(String(e)); }
  finally { busy.value=false; }
}
</script>
<template>
  <div class="incident-board">
    <div class="ops-row tools">
      <div class="ops-row">
        <button v-for="t in tabs" :key="t.key" type="button" class="ops-chip" :class="{chosen:scope === t.key}" @click="scope=t.key">{{ t.title }}</button>
        <button type="button" class="ops-chip" :class="{chosen:today}" @click="today=!today">今天</button>
        <button v-if="limitHosts.length || cluster.length" type="button" class="ops-link" @click="reset">清除范围 ×</button>
      </div>
      <n-input v-model:value="search" placeholder="搜索主机、症状、复盘" clearable style="max-width:230px" />
    </div>
    <div v-if="scope!=='resolved' && data.clusters.length" class="ops-panel related">
      <div class="ops-row"><b>同期异常</b><span class="ops-caption">首次异常相隔不超过 10 分钟，仅说明时间相关</span></div>
      <div class="ops-row">
        <button v-for="g in data.clusters" :key="g.symptom + g.startedAt" class="ops-chip" :class="{chosen:cluster.includes(g.incidentIds[0])}"
          @click="reset(); cluster=g.incidentIds; selected=g.incidentIds[0]">{{ symptomLabels[g.symptom] }} · {{ g.servers.length }} 台</button>
      </div>
    </div>
    <div v-if="current" class="ops-split">
      <div class="ops-index" aria-label="事件列表">
        <button v-for="item in cases" :key="item.id" class="ops-record" type="button"
          :aria-current="current.id === item.id ? 'true' : undefined" @click="selected=item.id">
          <div class="ops-row"><span class="ops-truncate">{{ name(data,item.serverId) }}</span>
            <small :class="'ops-'+tone(item,now)">{{ hint(item,now) }}</small>
          </div>
          <b class="ops-truncate">{{ title(data,item) }}</b>
          <div class="ops-caption">{{ relative(item.lastAt,now) }}<template v-if="item.memory.previous"> · 曾发生 {{ item.memory.previous }} 次</template>
            <template v-if="item.lesson"> · 已复盘</template><template v-else-if="item.acknowledgedAt && !item.resolvedAt"> · 已知悉</template>
          </div>
        </button>
      </div>
      <article class="ops-panel case-detail ops-copy">
        <header class="ops-row">
          <div class="ops-flex">
            <h3 class="ops-heading">{{ title(data,current) }} <small :class="'ops-'+tone(current,now)">{{ hint(current,now) }}</small></h3>
            <div class="ops-caption">{{ name(data,current.serverId) }} · 首次 {{ time(current.startedAt) }}</div>
          </div>
          <n-button v-if="!current.resolvedAt && !current.acknowledgedAt" :loading="busy" size="small" @click="annotate(current,null)">标记知悉</n-button>
          <n-button type="primary" secondary size="small" @click="emit('investigate',[current.serverId],direction(current))">{{ current.resolvedAt ? '再次复核' : '深入排查' }}</n-button>
        </header>
        <div class="facts">
          <span>有效观测 <b>{{ current.observations }} 次</b></span>
          <span v-if="current.peak!=null">峰值 <b>{{ valueOf(current,current.peak) }}</b></span>
          <span v-if="current.value!=null">上次有效值 <b>{{ valueOf(current,current.value) }}</b></span>
          <button v-if="current.serviceId" class="ops-link" @click="emit('topology',current.serviceId)">查看依赖 ›</button>
        </div>
        <div v-if="current.unverified" class="ops-warning">{{ current.observations ? '最近一次没有有效证据。已保留原事件，需再次采集才可确认恢复。' : '还未取得有效状态，请检查权限、监测配置和连接。暂时无法判断服务是否异常。' }}</div>
        <div v-if="current.events.some(e=>e.kind==='rechecked')" class="ops-caption">已补采并确认可用。期间未观测到故障，不计入复发次数。</div>
        <div v-if="current.memory.previous" class="memory">
          <div class="ops-row"><strong>同一问题曾恢复 {{ current.memory.previous }} 次</strong><small>{{ current.memory.reviewed }} 次人工复盘</small></div>
          <div v-if="current.memory.lastLesson">最近的人工结论　{{ lessonText(current.memory.lastLesson) }}</div>
          <span class="ops-caption">历史结论仅供排查参考，本次原因仍需验证。</span>
        </div>
        <section v-if="current.resolvedAt && !current.events.some(e=>e.kind==='rechecked')" class="review">
          <b>人工复盘</b><div class="ops-caption">记录已核实的原因和有效处置。只在本机按同一资产与症状匹配，不会改变执行权限。</div>
          <div class="ops-row">
            <n-select v-model:value="cause" aria-label="确认原因" class="ops-flex" :options="causeOptions" />
            <n-select v-model:value="treatment" aria-label="有效处置" class="ops-flex" :options="treatmentOptions" />
            <n-button size="small" :loading="busy" @click="annotate(current,{cause,treatment})">保存复盘</n-button>
          </div>
        </section>
        <b>事件时间线</b>
        <ol class="ops-timeline">
          <li v-for="(event,index) in current.events" :key="index">
            <time>{{ time(event.at) }}</time>
            <span :class="{ 'ops-success':event.kind === 'recovered' }">{{ transitions[event.kind] }}</span>
            <code v-if="event.value != null">{{ valueOf(current,event.value) }}</code>
            <button v-if="event.requestId" class="ops-link" @click="emit('task',event.requestId)">审计 ›</button>
          </li>
        </ol>
      </article>
    </div>
    <n-empty v-else class="ops-empty" :description="scope === 'open' ? '当前范围内没有未恢复事件' : '未找到匹配的历史事件'">
      <template #extra><n-button v-if="search || today || limitHosts.length || cluster.length" size="small" @click="reset">清除筛选</n-button></template>
    </n-empty>
  </div>
</template>
<style scoped>
.incident-board,.case-detail,.related,.review { display:grid;align-content:start;gap:14px;min-width:0; }
.case-detail { overflow-wrap:anywhere; }
.tools,.ops-record .ops-row,.memory .ops-row { justify-content:space-between; }
.facts { display:flex; flex-wrap:wrap;gap:10px 18px;color:var(--muted); }
.facts b { font-family:var(--mono); color:var(--emphasis); }
.memory,.review { display:grid; gap:7px; background:var(--field); border-radius:8px; padding:12px 14px; }
.memory { border-left:2px solid var(--accent); }
.review .ops-flex { min-width:115px; }
</style>
