<script setup lang="ts">
import { computed, ref } from "vue";
import { NButton, NCheckbox, NModal, useMessage } from "naive-ui";
import { deskApi, type Desk } from "../../api/workbench";
const props=defineProps<{ data:Desk }>();
const emit=defineEmits<{ close:[]; saved:[]; configure:[]; settings:[] }>();
const ticket=props.data.watchTicket;
const saving=ref(false);
const model=ref(props.data.dutyModel && !props.data.providerChanged);
const changed=computed(() => ticket!==props.data.watchTicket);
const watchers=computed(() => props.data.hosts.filter(h=>h.watch));
const msg=useMessage();
async function save(on:boolean) {
  if (on && (!ticket||changed.value||!watchers.value.length)) return;
  saving.value=true;
  try {
    await deskApi.duty(on?ticket:null,on&&model.value);
    msg.success(on?"增强值守已开启，下次巡检生效":"已关闭增强值守，基础巡检仍按原计划运行");
    emit("saved");
  } catch(e){msg.error(String(e));} finally{saving.value=false;}
}
</script>
<template>
  <n-modal show preset="card" title="增强值守" :mask-closable="!saving" :closable="!saving" style="width:min(530px,94vw)"
    @update:show="v=>{if(!v)emit('close')}">
    <div class="policy">
      <header>
        <strong>{{ ticket ? watchers.length + " 台主机 · 每 " + data.intervalMinutes + " 分钟" : "尚未设置值守范围" }}</strong>
        <n-button size="small" :disabled="saving" @click="emit('configure')">{{ ticket ? '调整主机和间隔' : '选择值守主机' }}</n-button>
      </header>
      <div v-if="ticket" class="scopes"><span v-for="h in watchers" :key="h.id">{{ h.name }}</span></div>
      <div class="point"><b>每轮核查已登记的服务</b>仅在应用运行、保险库解锁、AI 接入可用时执行。修改值守范围或间隔后需要重新开启增强值守。</div>
      <div class="point"><b>出现新异常或升级时补采证据</b>将结果存入工作台，事件变化时汇总提醒。所有后台步骤均为只读，绝不会自行修复。</div>
      <div v-if="ticket" class="point">
        <n-checkbox v-model:checked="model" :disabled="!data.modelReady || saving">允许在异常时调用已配置的模型排序</n-checkbox>
        <span>每小时最多 6 次研判，仅发送相邻两次的六项数字指标。更换提供方或模型后自动暂停发送。</span>
        <n-button v-if="!data.modelReady" text type="primary" @click="emit('settings')">前往模型设置</n-button>
      </div>
      <span v-if="changed || data.providerChanged" style="color:var(--warning)">{{ changed ? "值守范围已变化，请重新打开。" : "当前提供方或模型已变化，重新勾选并保存后才会继续研判。" }}</span>
    </div>
    <template #footer>
      <header>
        <n-button v-if="data.duty" text type="warning" :disabled="saving" @click="save(false)">关闭增强值守</n-button>
        <span style="flex:1" />
        <n-button :disabled="saving" @click="emit('close')">取消</n-button>
        <n-button type="primary" :loading="saving" :disabled="!ticket || changed || !watchers.length || !data.enabled || (model&&!data.modelReady)" @click="save(true)">
          {{ data.duty ? '保存增强值守' : '开启增强值守' }}
        </n-button>
      </header>
    </template>
  </n-modal>
</template>
<style scoped>
.policy { display:grid; gap:13px; }
header,.scopes { display:flex;align-items:center;gap:8px;justify-content:space-between; }
.scopes { flex-wrap:wrap;justify-content:flex-start;max-height:105px;overflow:auto; }
.scopes span { padding:4px 10px; background:var(--accent-soft);border-radius:6px;overflow-wrap:anywhere; }
.point { display:grid;gap:5px;color:var(--muted);font-size:13px; }
.point b { color:var(--text);font-size:14px; }
</style>
