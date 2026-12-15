<script setup lang="ts">
import { computed, onUnmounted, ref } from "vue";
import { NButton, NIcon, NModal, useMessage } from "naive-ui";
import { CheckmarkCircleOutline, CopyOutline, SparklesOutline } from "@vicons/ionicons5";
import {
  healthApi, investigation, measurement, metrics, type Diagnosis, type HealthServer, type Sample,
} from "../api/health";
import HealthMetrics from "./HealthMetrics.vue";

const props = defineProps<{ server: HealthServer; sample: Sample; modelReady: boolean; disabled: boolean }>();
const emit = defineEmits<{ task: [id: string]; settings: [] }>();
const message = useMessage();
const task = computed(() => investigation(props.server));
const fallback = ref(false);
const confirmation = ref(false);
const pending = ref(false);
const diagnosis = ref<Diagnosis>();
const hasMetrics = computed(() => props.sample.level !== "unknown" && metrics.some(m => props.sample.metrics[m.key] != null));
const prior = computed(() => props.server.history.slice(0, -1).reverse());
const previous = computed(() => prior.value.find(sample => sample.level !== "unknown"));
// 中间的超时或缺测不能解除异常。恢复时与最近一次有效的异常样本对照。
const baseline = computed(() => prior.value.find(sample => sample.level !== "unknown" && sample.level !== "partial"));
const resolved = computed(() => {
  const last = baseline.value;
  if (!last || props.sample.change !== "recovered") return [];
  return metrics.filter(m => last.signals.some(s => s.key === m.key))
    .map(m => m.title + " " + measurement(last, m) + " → " + measurement(props.sample, m));
});

// 组件按资产和最新样本切换，旧请求晚到时不把意见附在下一台机器或新的证据上。
let disposed = false;
onUnmounted(() => { disposed = true; });

async function copy() {
  if (!task.value || props.disabled) return;
  try {
    await navigator.clipboard.writeText(task.value);
    if (!disposed) message.success("已复制排查任务，可交给连接了 ServerDesk 的 AI");
  } catch {
    if (!disposed) fallback.value = true;
  }
}

async function diagnose() {
  if (!confirmation.value || pending.value || props.disabled || !props.modelReady || !hasMetrics.value) return;
  confirmation.value = false;
  pending.value = true;
  diagnosis.value = undefined;
  try {
    const result = await healthApi.diagnose(props.server.id, props.sample.id);
    if (!disposed && props.modelReady) diagnosis.value = result;
  } catch (error) {
    if (!disposed) message.error(diagnosisError(error));
  } finally {
    pending.value = false;
  }
}

// 提示下一步操作，不在前端直接回显服务响应、地址或原生错误。
function diagnosisError(error: unknown) {
  const text = String(error);
  if (/限流|额度|熔断/.test(text)) return "审查服务繁忙，请稍后重试";
  if (/超时/.test(text)) return "研判超时，请检查服务连接或在 AI 审查设置中调高超时";
  if (/截断/.test(text)) return "模型输出被截断，请在 AI 审查设置中调高输出预算";
  if (/密钥|认证|API Key/.test(text)) return "模型认证异常，请检查保险库和审查密钥";
  if (/授权|样本已更新|最新的有效/.test(text)) return "授权或样本已变化，请刷新巡检记录后重试";
  return "AI 研判未完成，请检查模型设置和巡检记录后重试";
}
</script>

<template>
  <div class="actions">
    <slot name="status" />
    <n-button v-if="modelReady && hasMetrics" size="small" type="primary" secondary :loading="pending"
      :disabled="disabled" @click="confirmation = true">
      <template #icon><n-icon :component="SparklesOutline" /></template>AI 研判
    </n-button>
    <n-button v-if="task" size="small" :disabled="disabled" @click="copy" title="仅复制主机与样本编号、采样时间、指标和只读排查要求">
      <template #icon><n-icon :component="CopyOutline" /></template>复制排查任务
    </n-button>
    <n-button v-if="!modelReady && hasMetrics" size="small" text type="primary" @click="emit('settings')">配置研判模型</n-button>
    <n-button v-if="sample.requestId" size="small" text type="primary" @click="emit('task', sample.requestId)">关联任务</n-button>
  </div>

  <section v-if="diagnosis && modelReady" class="health-diagnosis">
    <strong><n-icon :component="SparklesOutline" /> AI 研判</strong>
    <p>{{ diagnosis.summary }}</p>
    <ol><li v-for="(step, index) in diagnosis.steps" :key="index">{{ step }}</li></ol>
    <p><b>如何验证</b> {{ diagnosis.verification }}</p>
    <small>模型意见仅供参考，未执行操作。</small>
  </section>
  <section v-for="signal in sample.signals" :key="signal.key" class="evidence" :class="signal.level">
    <strong>{{ signal.title }}</strong>
    <span>{{ signal.evidence }}</span>
    <p>{{ signal.next }}</p>
  </section>
  <section v-if="sample.level === 'healthy'" class="evidence healthy">
    <strong>
      <n-icon :component="CheckmarkCircleOutline" />
      {{ sample.change === "recovered" ? "复查已恢复" : "本次未发现指标异常" }}
    </strong>
    <p v-for="line in resolved" :key="line">{{ line }}</p>
  </section>
  <section v-if="sample.issue || !hasMetrics" class="evidence issue">
    <strong>{{ hasMetrics ? "数据不完整" : "暂时无法判断" }}</strong>
    <p>{{ sample.issue || "请检查 SSH 连接及 Linux 采集环境后复查。" }}</p>
    <p v-if="baseline?.signals.length && !sample.signals.length">上次发现{{ baseline.signals[0].title }}，本次未验证恢复。</p>
  </section>
  <HealthMetrics :history="server.history" :latest="sample" @task="emit('task', $event)" />

  <n-modal v-model:show="confirmation" preset="card" title="确认 AI 研判" size="small" style="width:min(450px,92vw)">
    <p>将最近{{ previous ? "两次" : "一次" }}有效巡检的数字指标发送给已配置的审查模型，为排查建议排序。可能产生模型费用。</p>
    <p>不发送主机名、地址、命令或凭据。仅生成排查建议，不自动执行。</p>
    <template #footer>
      <div class="buttons">
        <n-button @click="confirmation = false">取消</n-button>
        <n-button type="primary" :disabled="disabled || !modelReady || !hasMetrics" @click="diagnose">确认发送</n-button>
      </div>
    </template>
  </n-modal>
  <n-modal v-model:show="fallback" preset="card" title="请手动选择并复制排查任务" size="small" style="width:min(550px,92vw)">
    <pre>{{ task }}</pre>
  </n-modal>
</template>

<style scoped>
.actions, .buttons { display:flex; align-items:center; flex-wrap:wrap; gap:10px; }
.actions { margin:14px 0; }
.buttons { justify-content:flex-end; }
section { font-size:13px; overflow-wrap:anywhere; }
.evidence + .evidence { border-top:1px solid var(--line-soft); margin-top:10px; padding-top:10px; }
.critical strong { color:var(--danger); }
.warning strong { color:var(--warning); }
.healthy strong { color:var(--success); }
.issue strong { color:var(--muted); }
strong { font-size:14px; margin-right:9px; }
.n-icon { vertical-align:-2px; }
p { margin:4px 0; color:var(--emphasis); line-height:1.65; }
p, li, span, strong { -webkit-user-select:text; user-select:text; }
span { font-variant-numeric:tabular-nums; }
.health-diagnosis { background:var(--field); border-left:2px solid var(--accent); border-radius:0 8px 8px 0; padding:12px 15px; margin-bottom:16px; }
.health-diagnosis strong { color:var(--accent); }
.health-diagnosis small { color:var(--muted); }
ol { padding-left:18px; margin:8px 0; }
li { margin-bottom:3px; }
pre { white-space:pre-wrap; overflow-wrap:anywhere; margin:0; }
</style>
