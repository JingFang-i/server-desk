<script setup lang="ts">
import { computed, ref } from "vue";
import { NButton, NEmpty } from "naive-ui";
import { phases, units, type Desk, type Phase, type Receipt } from "../../api/workbench";
import { name, shortService, time } from "./presentation";

const props = defineProps<{ data:Desk }>();
const emit = defineEmits<{ approvals: []; task:[id:string]; topology:[id:string]; verify:[id:string] }>();
const choice = ref("");
const current = computed(() => props.data.receipts.find(i=>i.id===choice.value) ?? props.data.receipts[0]);
function active(item:Receipt) { return props.data.active.some(a=>a.kind==="repair" && a.servers.includes(item.serverId)); }
function phase(item:Receipt):Phase {
  if (!active(item) && ["starting","verifying","rollingBack","awaitingApproval"].includes(item.phase)) return "manualCheck";
  return item.phase;
}
function tone(key:Phase) {
  if (key==="recovered") return "success";
  if (key==="manualCheck") return "danger";
  return ["rejected","expired","cancelled"].includes(key) ? "muted" : "warning";
}
const messages:Record<Phase,string> = {
  awaitingApproval:"请在 AI 核心中枢审批窗口核对服务、启动条件和回退条件。",
  rejected:"审批未通过，没有下发启动操作。",expired:"未在期限内完成审批，未下发启动操作。",
  cancelled:"预演、资产或策略已经变化，启动操作已停止。",starting:"启动指令正在处理，请等待验证。",
  verifying:"正在核对同一主进程和端口归属。",recovered:"已验证进程与端口。建议继续验证实际业务请求。",
  rollingBack:"验证未通过，正在核对回退结果。",rolledBack:"验证端口持续未监听，已停止本次实例。请核对端口配置与启动耗时。",
  manualCheck:"没有足够证据确认最终状态，请先只读复核并查看审计，避免重复执行。",
};
</script>
<template>
  <div v-if="current" class="ops-split">
    <div class="ops-index">
      <button v-for="item in data.receipts" :key="item.id" type="button" class="ops-record"
        :aria-current="item.id===current.id?'true':undefined" @click="choice=item.id">
        <b class="ops-truncate">{{ shortService(data,item.serviceId) }}</b>
        <span :class="'ops-'+tone(phase(item))">{{ phases[phase(item)] }}</span>
        <span class="ops-caption">{{ time(item.at) }}</span>
      </button>
    </div>
    <div class="ops-panel receipt ops-copy">
      <div class="ops-row">
        <h3 class="ops-heading">{{ name(data,current.serverId) }} · {{ shortService(data,current.serviceId) }}</h3>
        <span class="ops-pill" :class="'ops-'+tone(phase(current))">{{ phases[phase(current)] }}</span>
      </div>
      <div>{{ messages[phase(current)] }}</div>
      <div class="ops-row">
        <n-button v-if="phase(current)==='awaitingApproval'" type="primary" size="small" @click="emit('approvals')">前往审批</n-button>
        <n-button size="small" :disabled="active(current)" @click="emit('verify',current.serverId)">只读复核</n-button>
        <n-button size="small" @click="emit('topology',current.serviceId)">服务拓扑</n-button>
        <button class="ops-link" @click="emit('task',current.requestId)">查看审计 ›</button>
      </div>
      <ol class="ops-timeline">
        <li v-for="(m,i) in current.timeline" :key="i">
          <time>{{ time(m.at) }}</time>
          <b :class="'ops-'+tone(m.phase)">{{ phases[m.phase] }}</b>
          <span v-if="m.check?.unit">{{ units[m.check.unit] }}</span>
          <span v-if="m.check?.listening!=null">{{ m.check.listening?'端口已监听':'端口未监听' }}</span>
        </li>
      </ol>
    </div>
  </div>
  <n-empty v-else class="ops-empty" description="还没有提交过服务修复">
    <template #extra><span class="ops-caption">在应用拓扑中选择已授权服务进行只读预演。提交审批后，结果会显示在这里。</span></template>
  </n-empty>
</template>
<style scoped>
.receipt { display:grid; gap:14px; align-content:start;overflow-wrap:anywhere; }
</style>
