<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { NButton, NModal, NSpin } from "naive-ui";
import { availability, deskApi, units, type Desk, type Preview, type Service } from "../../api/workbench";
import { name, time } from "./presentation";
const props = defineProps<{ data: Desk; service: Service; now: number }>();
const emit = defineEmits<{ close: []; apply: [preview: Preview]; refresh: [] }>();
const version = props.data.version;
const plan = ref<Preview>();
const error = ref("");
const loading = ref(false);
let alive = true;
const valid = computed(() => props.data.version === version && plan.value?.planId &&
  plan.value.expiresAt && props.now < plan.value.expiresAt);
const c = props.service.config;
async function read() {
  loading.value = true;
  plan.value = undefined;
  error.value = "";
  try {
    const result = await deskApi.preview(props.service);
    if (alive) plan.value = result;
    emit("refresh");
  } catch(e) { if (alive) error.value = String(e); }
  finally {loading.value = false;}
}
onMounted(read);
onUnmounted(() => {alive=false;});
</script>
<template>
  <n-modal show preset="card" title="修复预演" style="width:min(565px,94vw)" :mask-closable="false"
    @update:show="v=>{if(!v)emit('close')}">
    <div class="preview">
      <header><strong>{{ c.application }} / {{ c.label }}</strong><span>{{ name(data,c.serverId) }}</span></header>
      <div><code>{{ c.unit }}</code> · TCP {{ c.port }}</div>
      <n-spin v-if="loading" description="只读核对单元和端口，尚未提交审批" style="min-height:110px" />
      <div v-if="error" class="blocked" role="alert">{{ error }}</div>
      <template v-if="plan">
        <div class="snapshot">
          <span>{{ time(plan.before.at) }}</span><b>{{ plan.before.unit ? units[plan.before.unit] : availability[plan.before.state] }}</b>
          <span>{{ plan.before.listening==null ? '端口待确认' : plan.before.listening ? '端口已占用' : '端口空闲' }}</span>
          <span>关联下游 {{ plan.affected }} 项</span>
        </div>
        <div v-if="plan.blockers.length" class="blocked" role="status">
          <strong>暂不能申请修复</strong>
          <div v-for="reason in plan.blockers" :key="reason">{{ reason }}</div>
        </div>
        <div v-else-if="!valid" class="blocked">预演已过期或目标配置已变更，请关闭后重新检查。</div>
        <ol v-if="plan.steps.length"><li v-for="step in plan.steps" :key="step">{{ step }}</li></ol>
        <div class="impact">{{ plan.impact }}</div>
        <span v-if="valid" class="expiry">预演在 {{ time(plan.expiresAt) }} 前有效，仅限一次。提交后仍须在审批中心批准。</span>
      </template>
    </div>
    <template #footer>
      <div class="footer">
        <n-button @click="emit('close')">关闭</n-button>
        <n-button v-if="error || (plan && !valid && data.version===version)" :loading="loading" @click="read">重新预演</n-button>
        <n-button type="primary" :disabled="!valid" @click="plan && valid && emit('apply',plan)">提交人工审批</n-button>
      </div>
    </template>
  </n-modal>
</template>
<style scoped>
.preview { display:grid; gap:12px;overflow-wrap:anywhere;user-select:text; }
header,.snapshot,.footer { display:flex;flex-wrap:wrap;align-items:center; gap:10px; }
header { justify-content:space-between; }
.footer { justify-content:flex-end; }
.snapshot,.blocked { padding:10px 13px; background:var(--field);border-radius:7px; font-size:13px; }
.blocked { color:var(--warning);display:grid;gap:5px; }
.impact { color:var(--warning); }
.expiry { font-size:13px;color:var(--muted); }
ol { margin:0; padding-left:22px; }
li+li { margin-top:6px; }
</style>
