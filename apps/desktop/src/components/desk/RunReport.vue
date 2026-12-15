<script setup lang="ts">
import { computed } from "vue";
import { NButton, NIcon, useMessage } from "naive-ui";
import { CheckmarkCircleOutline, CopyOutline, TimeOutline, WarningOutline } from "@vicons/ionicons5";
import { metrics } from "../../api/health";
import { availability, directions, planners, probeLabels, supportLabels, type Desk, type Report } from "../../api/workbench";
import { name, observation, shortService, time, stale } from "./presentation";
const props = defineProps<{ data: Desk; report: Report; now: number }>();
const emit = defineEmits<{ verify: [id: string]; task: [id: string]; incident: [id: string]; topology: [id: string]; preview: [id: string] }>();
const msg = useMessage();
const sources = { manual: "手动", mcp: "MCP", watch: "值守" };
const fields = computed(() => metrics.map(m => {
  const v = props.report.metrics[m.key];
  const old = props.report.previous?.[m.key];
  const delta = old == null || v == null ? null : v - old;
  return { ...m, v, old, delta, tone: v == null ? "muted" : (m.key === "failed" ? v > 0 : m.key === "load" ? v >= 100
    : v >= (m.key === "memory" ? 85 : m.key === "swap" ? 75 : 80)) ? "warning" : "" };
}));
const available = (id: string) => props.data.services.find(s => s.id === id);
const warning = computed(() => props.report.partial || props.report.response.length > 0 ||
  !!props.report.findings?.length || props.report.evidence.some(e => e.noteworthy));
async function copy() {
  const r = props.report;
  // 交接材料只含本地固定建议、数字与时间，不拼接主机名、标签、端口和自定义内容。
  const text = [
    "ServerDesk · " + directions[r.focus] + " · " + time(r.at), r.summary,
    r.issue, r.partial ? "有证据缺口，需复核" : "", r.hypothesis ? "待验证假设  " + r.hypothesis : "",
    ...fields.value.map(m => m.title + "  " + (m.v == null ? "缺测" : m.v + m.unit)),
    ...(r.findings || []).map(f => supportLabels[f.support] + " · " + f.title + "  " + f.evidence + " " + f.verify),
    ...r.evidence.map(e => probeLabels[e.probe] + "  " + e.finding),
    ...r.response.flatMap(p => [p.situation, p.next, "验证  " + p.verify, "回退  " + p.fallback]),
  ].filter(Boolean).join("\n");
  try { await navigator.clipboard.writeText(text); msg.success("已复制不含主机标识的交接摘要"); }
  catch { msg.warning("无法访问剪贴板，请选中报告复制"); }
}
</script>

<template>
  <section class="ops-panel report-panel ops-copy" aria-label="排查报告">
    <header class="ops-row">
      <div class="ops-flex">
        <h3 class="ops-heading report-name">{{ name(data,report.serverId) }}</h3>
        <div class="ops-caption">{{ time(report.at) }} · {{ sources[report.source] }} · {{ directions[report.focus] }}</div>
      </div>
      <n-button size="small" title="复制不含主机标识的摘要" @click="copy">
        <template #icon><n-icon :component="CopyOutline" /></template>交接摘要
      </n-button>
      <n-button type="primary" size="small" secondary @click="emit('verify',report.serverId)">复核</n-button>
    </header>
    <div class="conclusion">
      <n-icon :component="warning ? WarningOutline : CheckmarkCircleOutline"
        :class="warning ? 'ops-warning' : 'ops-success'" size="20" />
      <strong>{{ report.summary }}</strong>
      <span v-if="stale(report.at,now)" class="ops-pill ops-muted">历史快照</span>
    </div>
    <p v-if="report.issue || report.partial" class="ops-warning">{{ report.issue || "部分步骤或依赖缺少有效证据，请复核。" }}</p>
    <div class="observations">
      <div v-for="item in fields" :key="item.key" :title="item.old == null ? '没有上次有效指标' : '上次 ' + item.old + item.unit">
        <span>{{ item.title }}</span>
        <b :class="'ops-' + item.tone">{{ item.v == null ? '—' : item.v + item.unit }}</b>
        <span v-if="item.delta != null" class="delta" :class="item.delta < 0 ? 'ops-success' : item.delta > 0 ? 'ops-warning' : ''">
          {{ item.delta === 0 ? '持平' : (item.delta > 0 ? '↑ ' : '↓ ') + Math.abs(item.delta) + (item.key === 'failed' ? ' 个' : ' 点') }}
        </span>
      </div>
    </div>
    <div v-if="report.previousAt" class="ops-caption">对比 {{ time(report.previousAt) }} 的有效样本。每核负载是每核一分钟负载乘以 100。</div>
    <section v-if="report.findings?.length" class="proof-list" aria-label="排查判断">
      <div class="ops-row">
        <h4 class="ops-flex">优先核实的方向</h4>
        <span v-if="report.synthesis==='model'" class="ops-pill ops-accent">AI 已复核排序</span>
        <span v-else-if="report.synthesis==='fallback'" class="ops-caption">复核未返回有效排序，沿用本机顺序</span>
      </div>
      <div v-for="item in report.findings" :key="item.kind" class="interpretation">
        <div class="ops-row">
          <b>{{ item.title }}</b>
          <small :class="item.support==='observed'?'ops-warning':'ops-muted'">{{ supportLabels[item.support] }}</small>
        </div>
        <p>{{ item.evidence }}</p>
        <p class="ops-muted">{{ item.verify }}</p>
      </div>
    </section>
    <section v-if="report.hypothesis" class="model-note">
      <div class="ops-row"><span class="ops-pill ops-accent">AI 研判</span>补采前的初始假设</div>
      <p>{{ report.hypothesis }}</p>
      <span class="ops-caption">{{ report.verification }}</span>
    </section>
    <div v-else class="ops-caption">{{ planners[report.planner] }}</div>
    <div v-if="report.services.length" class="proof-list">
      <h4>应用可用性</h4>
      <button v-for="service in report.services" :key="service.id" class="service-proof" type="button" @click="emit('topology',service.id)">
        <span class="ops-truncate">{{ shortService(data,service.id) }}</span>
        <span v-if="service.upstreamAlerts" class="ops-warning">上游异常 {{ service.upstreamAlerts }}</span>
        <span v-else-if="service.uncertain" class="ops-muted">依赖待核实</span>
        <span v-if="service.affected" class="ops-muted">关联下游 {{ service.affected }}</span>
        <span :class="service.check.state === 'available' ? 'ops-success' : 'ops-warning'">{{ availability[service.check.state] }} ›</span>
      </button>
    </div>
    <div v-if="report.evidence.length" class="proof-list">
      <h4>排查证据 <span class="ops-caption">{{ report.evidence.length }} 步</span></h4>
      <details v-for="(e,i) in report.evidence" :key="e.probe" class="ops-detail">
        <summary>
          <span class="index">{{ i+1 }}</span>
          <span class="ops-flex"><b>{{ probeLabels[e.probe] }}</b><span class="finding">{{ e.finding }}</span></span>
          <span v-if="e.noteworthy" class="ops-warning">关注</span>
          <span v-else-if="!Object.keys(e.numbers).length" class="ops-muted">缺测</span>
        </summary>
        <div class="step-body">
          <div class="ops-caption">{{ time(e.at) }} · {{ e.reason }}</div>
          <div class="values"><code v-for="(n,key) in e.numbers" :key="key">{{ observation(String(key),n) }}</code></div>
        </div>
      </details>
    </div>
    <div v-if="report.response.length" class="proof-list">
      <h4>处置建议</h4>
      <div v-for="plan in report.response" :key="plan.incidentId" class="response">
        <button type="button" class="ops-link" @click="emit('incident',plan.incidentId)">{{ plan.situation }} ›</button>
        <p>{{ plan.next }}</p>
        <p class="ops-muted"><span class="ops-success">复核</span>　{{ plan.verify }}</p>
        <p class="ops-muted">回退　{{ plan.fallback }}</p>
        <n-button v-if="plan.serviceId && available(plan.serviceId)?.config.allowRecovery" size="small" @click="emit('preview',plan.serviceId)">只读预演</n-button>
      </div>
    </div>
    <button type="button" class="ops-link" @click="emit('task',report.requestId)"><n-icon :component="TimeOutline" />查看完整审计链</button>
  </section>
</template>

<style scoped>
.report-panel { min-width:0; display:grid; gap:13px; align-content:start; overflow-wrap:anywhere; }
.report-name { margin-bottom:2px; }
.report-panel h4,.report-panel p { margin:0; }
.conclusion { display:flex; align-items:flex-start; gap:8px; line-height:20px; }
.observations { display:grid; grid-template-columns:repeat(auto-fit,minmax(82px,1fr)); padding:12px 4px; background:var(--field); border-radius:9px; row-gap:10px; }
.observations>div { display:grid; gap:3px; justify-items:center; align-content:start; color:var(--muted); font-size:11px; }
.observations b { font:600 16px var(--mono); color:var(--text); }
.observations .delta { font-size:11px; }
.model-note,.response { border-left:2px solid var(--accent); background:#1b2b40; border-radius:3px 8px 8px 3px; padding:12px; }
.model-note p,.response p { margin:5px 0; }
.response { background:var(--field); border-color:var(--control-line); }
.proof-list { display:grid; gap:8px; }
.proof-list h4 { font-size:14px; }
.interpretation { display:grid; gap:3px; padding:8px 0; border-top:1px solid var(--line-soft); }
.interpretation b { color:var(--text); }
.interpretation small { font-size:12px; }
.service-proof { display:flex; gap:10px; text-align:left; align-items:center; flex-wrap:wrap; border:0; background:var(--field);color:var(--text); border-radius:7px; padding:9px 12px; cursor:pointer; }
.service-proof .ops-truncate { flex:auto; }
.index { align-self:start; font:500 12px var(--mono);text-align:center; width:20px; line-height:20px; border-radius:50%; background:var(--surface-raised); color:var(--accent); }
.finding { display:block; color:var(--emphasis); margin-top:2px; }
.step-body { padding:0 0 9px 30px; }
.values { display:flex; gap:5px; flex-wrap:wrap; margin-top:8px; }
.values code { font-size:12px; color:var(--emphasis); background:var(--field); padding:3px 6px; border-radius:4px; }
</style>
