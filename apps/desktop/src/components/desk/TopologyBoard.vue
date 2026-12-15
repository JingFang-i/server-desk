<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";
import { NButton, NEmpty, NIcon, NInput, NSelect } from "naive-ui";
import { AddOutline, GitNetworkOutline, ListOutline, SearchOutline, SettingsOutline } from "@vicons/ionicons5";
import type { Desk, Focus, Service } from "../../api/workbench";
import { name, serviceStatus, shortService, stateTone, time } from "./presentation";
import ServiceEditor from "./ServiceEditor.vue";

const props=defineProps<{ data:Desk; now:number; filter:{ serviceId?:string; app?:string; host?:string } }>();
const emit=defineEmits<{ refresh: []; preview:[id:string]; investigate:[ids:string[],focus:Focus] }>();
const app=ref<string|null>(null);
const query=ref("");
const selected=ref("");
const list=ref(false);
const canvas=ref<HTMLElement>();
const editor=ref<{ existing:Service|null }>();
const savedId=ref("");
const applications=computed(() => [...new Set(props.data.services.map(s => s.config.application))].map(label=>({label,value:label})));
const view=computed(() => props.data.services.filter(s => !app.value || s.config.application===app.value)
  .filter(s => [s.config.application,s.config.label,s.config.unit,s.config.port,name(props.data,s.config.serverId)].join(" ").toLowerCase().includes(query.value.trim().toLowerCase())));
const current=computed(() => view.value.find(s => s.id===selected.value) ?? view.value[0]);
const relation=computed(() => props.data.relations.find(r=>r.serviceId===current.value?.id));
const related=computed(() => new Set([...(current.value?.config.requires || []),...(relation.value?.affected || []),...(relation.value?.upstreamAlerts || [])]));
const checkHosts=computed(() => [...new Set(view.value.map(s=>s.config.serverId))]);
const WIDTH=184, HEIGHT=80, GAP=52;
const graph=computed(() => {
  const nodes=new Map(view.value.map(s=>[s.id,s]));
  const memo=new Map<string,number>();
  function depth(service:Service,seen=new Set<string>()):number {
    if (memo.has(service.id)) return memo.get(service.id)!;
    if (seen.has(service.id)) return 0;
    seen.add(service.id);
    const layer=service.config.requires.reduce((n,id) => {
      const dep=nodes.get(id);
      return dep ? Math.max(n,1+depth(dep,seen)) : n;
    },0);
    seen.delete(service.id);
    memo.set(service.id,layer);
    return layer;
  }
  const groups:Service[][]=[];
  for (const s of view.value) (groups[depth(s)]??=[]).push(s);
  const rows=Math.max(1,...groups.map(items=>items.length));
  const width=groups.length*(WIDTH+GAP)-GAP+36;
  const height=Math.max(194,rows*(HEIGHT+18)+30);
  const positions=groups.flatMap((group,i) => group.map((s,j) => ({
    service:s,x:18+i*(WIDTH+GAP), y:Math.round((height-group.length*(HEIGHT+18))/2+j*(HEIGHT+18)+9),
  })));
  const edges=positions.flatMap(to => to.service.config.requires.flatMap(key=>{
    const from=positions.find(item=>item.service.id===key);
    if (!from) return [];
    const x=from.x+WIDTH,y=from.y+HEIGHT/2, x2=to.x-5,y2=to.y+HEIGHT/2;
    return [{ id:key+"-"+to.service.id, active:current.value?.id===key||current.value?.id===to.service.id,
      d:"M "+x+" "+y+" C "+(x+32)+" "+y+" "+(x2-32)+" "+y2+" "+x2+" "+y2 }];
  }));
  return {width,height,positions,edges};
});

function select(id:string) {
  if (!view.value.some(s=>s.id===id)) {query.value="";app.value=null;}
  selected.value=id;
  void nextTick(() => {
    const element=Array.from(canvas.value?.querySelectorAll<HTMLElement>("[data-service]")??[]).find(el=>el.dataset.service===id);
    if (element && canvas.value) {
      canvas.value.scrollLeft=Math.max(0,element.offsetLeft + WIDTH/2 - canvas.value.clientWidth/2);
      canvas.value.scrollTop=Math.max(0,element.offsetTop + HEIGHT/2 - canvas.value.clientHeight/2);
    }
  });
}
watch(() => props.filter,f => {
  app.value=f.app||null;
  query.value="";
  if (f.serviceId) select(f.serviceId);
}, {immediate:true});
function saved(id:string) {
  editor.value=undefined;
  savedId.value=id;
  query.value="";app.value=null;
  emit("refresh");
}
watch(() => props.data.version,()=>{
  if (savedId.value) { select(savedId.value); savedId.value=""; }
});
</script>

<template>
  <div class="topology-board">
    <header class="ops-row">
      <n-select v-model:value="app" clearable filterable class="app-options" :options="applications" placeholder="全部应用" />
      <n-input v-model:value="query" class="ops-flex" placeholder="按主机、服务、单元或端口查找" clearable>
        <template #prefix><n-icon :component="SearchOutline" /></template>
      </n-input>
      <n-button :title="list ? '图形视图' : '列表视图'" :aria-label="list ? '图形视图' : '列表视图'" @click="list=!list">
        <template #icon><n-icon :component="list ? GitNetworkOutline : ListOutline"/></template>
      </n-button>
      <n-button type="primary" :disabled="!data.hosts.length" @click="editor={existing:null}">
        <template #icon><n-icon :component="AddOutline"/></template>登记服务
      </n-button>
    </header>
    <template v-if="current">
      <section class="ops-panel graph-area" aria-label="服务关系图">
        <div class="ops-row graph-head">
          <span>上游依赖 → 下游服务　<span class="ops-caption">{{ view.length }} 个服务 · {{ checkHosts.length }} 台主机</span></span>
          <n-button size="small" :disabled="checkHosts.length>8" :title="checkHosts.length>8?'请筛选至 8 台以内':''"
            @click="emit('investigate',checkHosts,'services')">检查当前范围</n-button>
        </div>
        <div v-if="!list" ref="canvas" class="graph-scroll">
          <div class="graph" :style="{ width:graph.width+'px',height:graph.height+'px' }">
            <svg :width="graph.width" :height="graph.height" aria-hidden="true">
              <defs><marker id="flow-arrow" markerWidth="6" markerHeight="6" refX="4" refY="3" orient="auto"><path d="M 0 0 L 5 3 L 0 6 Z" fill="#6886a6" /></marker></defs>
              <path v-for="edge in graph.edges" :key="edge.id" fill="none" :stroke="edge.active?'#78bdff':'#48607b'"
                :stroke-width="edge.active?2:1.5" :d="edge.d" marker-end="url(#flow-arrow)" />
            </svg>
            <button v-for="{service:s,x,y} in graph.positions" :key="s.id" class="service-node" type="button" :data-service="s.id"
              :title="s.config.application+' / '+s.config.label+' · '+name(data,s.config.serverId)"
              :aria-pressed="current.id===s.id" :class="{related:related.has(s.id)}"
              :style="{ left:x+'px',top:y+'px',width:WIDTH+'px',height:HEIGHT+'px' }" @click="select(s.id)">
              <span class="ops-caption ops-truncate">{{ s.config.application }}</span>
              <b class="ops-truncate">{{ s.config.label }}</b>
              <span class="node-meta"><i :class="'ops-'+stateTone(s.latest,now)"></i><span :class="'ops-'+stateTone(s.latest,now)">{{ serviceStatus(s,now) }}</span><small class="ops-truncate">{{ name(data,s.config.serverId) }}</small></span>
            </button>
          </div>
        </div>
        <div v-else class="service-table">
          <button v-for="s in view" :key="s.id" :aria-pressed="s.id===current.id" @click="select(s.id)">
            <span class="ops-truncate">{{ s.config.application }} / {{ s.config.label }}</span>
            <span class="ops-truncate">{{ name(data,s.config.serverId) }}</span>
            <span>{{ s.config.requires.length }} 项依赖</span>
            <span :class="'ops-'+stateTone(s.latest,now)">{{ serviceStatus(s,now) }}</span>
          </button>
        </div>
      </section>
      <section class="ops-panel service-detail ops-copy">
        <div class="ops-row">
          <div class="ops-flex">
            <h3 class="ops-heading">{{ current.config.label }} <span class="ops-pill" :class="'ops-'+stateTone(current.latest,now)">{{ serviceStatus(current,now) }}</span></h3>
            <div class="ops-caption">{{ name(data,current.config.serverId) }} · {{ current.config.application }} · {{ time(current.latest?.at) }}</div>
          </div>
          <n-button size="small" @click="editor={existing:current}"><template #icon><n-icon :component="SettingsOutline" /></template>编辑</n-button>
          <n-button size="small" @click="emit('investigate',[current.config.serverId],'services')">检查主机</n-button>
          <n-button v-if="current.config.allowRecovery" size="small" type="primary" secondary @click="emit('preview',current.id)">修复预演</n-button>
        </div>
        <div class="ops-row">
          <code v-if="current.config.unit">{{ current.config.unit }}</code>
          <code v-if="current.config.port">TCP {{ current.config.port }}</code>
          <span v-if="current.latest?.restarts!=null">自动重启 {{ current.latest.restarts }} 次</span>
          <span class="ops-caption">{{ current.config.allowRecovery ? '启动需人工审批' : '仅监测' }}</span>
        </div>
        <template v-if="relation">
          <div v-if="relation.uncertain" class="ops-warning">存在不可见、已移除、过期或尚未检查的上游依赖。请先核实依赖，修复预演会暂停。</div>
          <div v-if="relation.upstreamAlerts.length" class="ops-row"><span class="ops-warning">优先核实</span>
            <button v-for="id in relation.upstreamAlerts" :key="id" class="ops-link" @click="select(id)">{{ shortService(data,id) }} ›</button>
          </div>
          <div v-for="item in [{ label:'直接依赖', ids:current.config.requires },{ label:'可能影响',ids:relation.affected }]" :key="item.label" class="ops-row">
            <span class="ops-caption">{{ item.label }}</span>
            <span v-if="!item.ids.length">暂无可见服务</span>
            <button v-for="id in item.ids" :key="id" class="ops-chip" @click="select(id)">{{ shortService(data,id) }}</button>
          </div>
        </template>
        <span class="ops-caption">基于手动登记的依赖和最近 15 分钟的观测。监听状态不能证明业务请求成功。</span>
      </section>
    </template>
    <n-empty v-else class="ops-empty" :description="data.services.length?'没有匹配的服务':'先登记应用的服务单元或监听端口，再添加上游依赖'">
      <template #extra><p class="ops-caption">仅检查明确登记的目标，不会自动扫描网络。</p></template>
    </n-empty>
    <ServiceEditor v-if="editor" :data="data" :existing="editor.existing" :host="filter.host" :app="app||undefined" @close="editor=undefined" @saved="saved" />
  </div>
</template>
<style scoped>
.topology-board,.service-detail { display:grid; align-content:start; gap:13px;min-width:0;overflow-wrap:anywhere; }
.app-options { max-width:190px; }
.graph-area { padding:0!important; overflow:hidden; }
.graph-head { padding:11px 15px; justify-content:space-between; border-bottom:1px solid var(--line); }
.graph-scroll { overflow:auto;max-height:clamp(175px,36vh,500px);background:radial-gradient(#25384e 1px,transparent 1px) 0 0 / 16px 16px,var(--field); }
.graph { position:relative; margin:auto; }
.graph svg { position:absolute;inset:0;pointer-events:none; }
.service-node { position:absolute;display:grid;grid-template-rows:auto auto auto;align-content:center;gap:2px; cursor:pointer;padding:8px 12px;border:1px solid var(--control-line);background:var(--surface);border-radius:10px;text-align:left;color:var(--text);font-family:inherit; }
.service-node.related { border-color:#48709a; }
.service-node:hover,.service-node[aria-pressed=true] { background:var(--accent-soft);border-color:var(--accent); }
.node-meta { display:flex;align-items:center; gap:6px;color:var(--muted);font-size:12px; }
.node-meta i { border-radius:50%;width:7px;height:7px;background:currentColor;flex:none; }
.node-meta span { flex:none; }
.node-meta small { font-size:11px;margin-left:auto; }
.service-table { display:grid;max-height:40vh; overflow:auto; }
.service-table button { display:grid;gap:6px;grid-template-columns:2fr 1fr 90px 80px;text-align:left;padding:10px 14px;cursor:pointer;color:var(--text);background:transparent; border:0;border-bottom:1px solid var(--line-soft); }
.service-table button:hover,.service-table button[aria-pressed=true] { background:var(--accent-soft); }
.service-detail code { padding:3px 7px; background:var(--field);border-radius:5px; }
.service-detail .ops-flex { min-width:160px; }
</style>
