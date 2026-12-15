<script setup lang="ts">
import { computed, ref } from "vue";
import { NButton, NModal } from "naive-ui";
import { healthLabels, measurement, metrics, type Metric, type Sample } from "../api/health";

const props = defineProps<{ latest: Sample; history: Sample[] }>();
const emit = defineEmits<{ task: [id: string] }>();
const show = ref(false);
const source = { manual: "手动", watch: "值守", mcp: "MCP" };
const newestFirst = computed(() => [...props.history].reverse());

// 每个采样占一个位置。缺测断线，孤立点单独标记，且不跨过缺测计算变化。
function trace(metric: Metric) {
  const values = props.history.map(item => item.metrics[metric.key]);
  const maximum = Math.max(metric.key === "failed" ? 1 : 100, ...values.map(v => v ?? 0));
  const xs = Math.max(1, values.length - 1);
  const points: { x: number; y: number }[] = [];
  let line = "";
  values.forEach((value, i) => {
    if (value == null) return;
    const x = values.length === 1 ? 97 : 3 + (i / xs) * 94;
    const y = 24 - (value / maximum) * 20;
    line += (values[i - 1] == null ? "M" : "L") + x + "," + y;
    if (i === values.length - 1 || (values[i - 1] == null && values[i + 1] == null)) points.push({ x, y });
  });
  const current = props.latest.metrics[metric.key];
  const before = values[values.length - 2];
  const delta = current != null && before != null ? current - before : null;
  const diff = delta == null ? "" : delta === 0 ? "持平" : (delta > 0 ? "↑ " : "↓ ") + Math.abs(delta);
  const signal = props.latest.signals.find(item => item.key === metric.key);
  return { ...metric, line, points, diff, level: signal?.level, value: measurement(props.latest, metric) };
}

const trends = computed(() => metrics.map(trace));
</script>

<template>
  <section aria-label="指标趋势">
    <div class="trend-heading">
      <strong>指标趋势</strong>
      <n-button text type="primary" size="small" @click="show = true">查看 {{ history.length }} 次记录</n-button>
    </div>
    <div class="metrics">
      <div v-for="m in trends" :key="m.key" class="metric" :class="m.level">
        <div>{{ m.title }}<small v-if="m.diff">{{ m.diff }}</small></div>
        <div>
          <b>{{ m.value }}</b>
          <svg viewBox="0 0 100 28" preserveAspectRatio="none" aria-hidden="true">
            <path d="M0 24H100" stroke="var(--control-line)" stroke-dasharray="3 3" />
            <path :d="m.line" stroke="currentColor" stroke-linejoin="round" vector-effect="non-scaling-stroke" fill="none" stroke-width="1.5" />
            <circle v-for="point in m.points" :key="point.x" v-bind="{ cx: point.x, cy: point.y }" r="2.6" fill="currentColor" />
          </svg>
        </div>
      </div>
    </div>
    <small class="legend">每核负载为一分钟平均负载除以核数。箭头表示较上次变化，使用率按百分点计算。缺测处断线。</small>
    <n-modal v-model:show="show" preset="card" title="巡检记录" size="small" style="width:min(840px,94vw)">
      <div class="records">
        <table>
          <thead>
            <tr>
              <th>采样时间</th>
              <th>来源</th>
              <th>结果</th>
              <th v-for="metric in metrics" :key="metric.key">{{ metric.title }}</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="sample in newestFirst" :key="sample.id">
              <td>{{ new Date(sample.at).toLocaleString("zh-CN", { hour12: false }) }}</td>
              <td>
                <n-button v-if="sample.requestId" text type="primary" size="small"
                  @click="emit('task', sample.requestId)">{{ source[sample.source] }} 任务</n-button>
                <template v-else>{{ source[sample.source] }}</template>
              </td>
              <td :class="sample.level" :title="sample.issue || undefined">{{ healthLabels[sample.level] }}</td>
              <td v-for="metric in metrics" :key="metric.key">{{ measurement(sample, metric) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
    </n-modal>
  </section>
</template>

<style scoped>
.trend-heading, .metric div { display:flex; align-items:center; justify-content:space-between; gap:6px; }
.trend-heading { margin:18px 0 10px; }
.metrics { display:grid; grid-template-columns:repeat(3,minmax(0,1fr)); gap:8px; }
.metric { padding:8px 11px; border-radius:8px; background:var(--field); font-size:12px; color:var(--muted); }
.metric b { color:var(--metric-value,var(--text)); font-size:17px; font-weight:600; font-variant-numeric:tabular-nums; }
.metric small { font-size:12px; font-variant-numeric:tabular-nums; }
.metric svg { display:block; height:26px; flex:1; min-width:0; max-width:102px; color:var(--metric-value,var(--accent)); }
.metric div + div { margin-top:3px; }
.critical { --metric-value:var(--danger); }
.warning { --metric-value:var(--warning); }
.legend { display:block; font-size:12px; color:var(--muted); margin-top:10px; }
.records { overflow:auto; max-height:65vh; }
table { width:100%; border-spacing:0; white-space:nowrap; font-size:13px; font-variant-numeric:tabular-nums; text-align:right; }
td, th { padding:8px; border-bottom:1px solid var(--line); color:var(--metric-value,var(--emphasis)); }
th { position:sticky; top:0; z-index:1; font-weight:500; color:var(--muted); background:var(--field); }
td:first-child, th:first-child { text-align:left; }
@media (max-width:760px) { .metrics { grid-template-columns:repeat(2,minmax(0,1fr)); } }
</style>
