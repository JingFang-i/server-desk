<script setup lang="ts">
import { computed, ref } from "vue";
import { NButton, NCheckbox, NForm, NFormItem, NInput, NInputNumber, NModal, NPopconfirm, NSelect, useMessage } from "naive-ui";
import { deskApi, type Definition, type Desk, type Service } from "../../api/workbench";
import { name, serverOptions } from "./presentation";

const props = defineProps<{ data: Desk; existing: Service | null; host?: string; app?: string }>();
const emit = defineEmits<{ close: []; saved: [id: string] }>();
const msg = useMessage();
const version = props.data.version;
const draft = ref<Definition>(props.existing ? { ...props.existing.config, requires: [...props.existing.config.requires] } : {
  serverId: props.host || (props.data.hosts.length === 1 ? props.data.hosts[0].id : ""),
  label: "", application: props.app || "", unit: "", port: null, allowRecovery: false, requires: [],
});
const revisions = new Map(props.data.hosts.map(h => [h.id,h.revision]));
const unavailable = computed(() => props.data.relations.find(r=>r.serviceId===props.existing?.id)?.unavailableDependencies ?? false);
const dropUnavailable = ref(false);
const revision = computed(() => revisions.get(draft.value.serverId));
const saving = ref(false);
const hosts = computed(() => serverOptions(props.data));
const services = computed(() => props.data.services.filter(s => s.id !== props.existing?.id).map(s => ({
  value:s.id,label:s.config.application + " / " + s.config.label + " · " + name(props.data,s.config.serverId),
})));
const changed = computed(() => version !== props.data.version || (!!draft.value.serverId &&
  (!revision.value || props.data.hosts.find(h=>h.id===draft.value.serverId)?.revision!==revision.value)));
const valid = computed(() => !!revision.value && (!unavailable.value || dropUnavailable.value) && !!draft.value.application.trim() && !!draft.value.label.trim()
  && (!!draft.value.unit.trim() || !!draft.value.port) && draft.value.requires.length <= 12 && !changed.value);
const replacesTarget = computed(() => !!props.existing && (props.existing.config.unit !== draft.value.unit.trim()
  || props.existing.config.port !== draft.value.port));
async function save() {
  if (!valid.value || !revision.value || saving.value) return;
  saving.value = true;
  try {
    const c = draft.value;
    const id = await deskApi.save({ ...c, application: c.application.trim(), label:c.label.trim(), unit:c.unit.trim(),
      allowRecovery: c.allowRecovery && !unavailable.value },
      props.existing?.id || null,version,revision.value,unavailable.value && dropUnavailable.value);
    msg.success("监测配置已保存。运行排查后可查看服务状态");
    emit("saved", id);
  } catch (e) { msg.error(String(e)); }
  finally { saving.value = false; }
}
async function remove(item: Service) {
  saving.value = true;
  try { await deskApi.remove(item,version); msg.success("已移除登记，未操作远端"); emit("saved",""); }
  catch (e) { msg.error(String(e)); }
  finally { saving.value=false; }
}
</script>

<template>
  <n-modal :show="true" preset="card" :title="existing ? '编辑服务' : '登记应用服务'" :mask-closable="false"
    :style="{ width: 'min(580px, 94vw)' }" :close-on-esc="!saving" :closable="!saving" @close="emit('close')" @update:show="value => { if (!value) emit('close') }">
    <n-form class="service-form" label-placement="top" :show-feedback="false" @submit.prevent="save">
      <n-form-item label="所在主机" class="entire">
        <n-select filterable :disabled="!!existing" :options="hosts" :value="draft.serverId || null" placeholder="选择授权主机" @update:value="v => { draft.serverId=v;draft.allowRecovery=false }" />
      </n-form-item>
      <n-form-item label="应用"><n-input v-model:value="draft.application" placeholder="例如 订单系统" :maxlength="48" /></n-form-item>
      <n-form-item label="服务名称"><n-input v-model:value="draft.label" placeholder="例如 接口服务" :maxlength="48" /></n-form-item>
      <n-form-item label="systemd 单元">
        <n-input :value="draft.unit" placeholder="例如 orders.service" :maxlength="96" @update:value="v => {draft.unit=v;draft.allowRecovery=false}" />
      </n-form-item>
      <n-form-item label="主机本地 TCP 端口">
        <n-input-number :value="draft.port" :show-button="false" :min="1" :max="65535" :precision="0"
          placeholder="例如 8080" clearable @update:value="v => {draft.port=v;draft.allowRecovery=false}" />
      </n-form-item>
      <small class="entire">单元与端口至少填写一项。每台主机最多登记 6 个服务，端口仅检查本机是否监听。</small>
      <n-form-item label="上游依赖" class="entire">
        <n-select v-model:value="draft.requires" multiple filterable clearable :options="services" placeholder="选择本服务依赖的上游，可留空" />
      </n-form-item>
      <div v-if="unavailable" class="entire consent">
        <small class="warning">部分上游已移除或不可见。可以取消编辑，先恢复访问权限，也可以重新指定依赖。</small>
        <n-checkbox v-model:checked="dropUnavailable">保存时解除不可见的关联，并关闭启动修复</n-checkbox>
      </div>
      <div v-else class="entire consent">
        <n-checkbox v-model:checked="draft.allowRecovery" :disabled="!draft.port || !draft.unit.trim()">允许为本业务单元申请启动与条件回退</n-checkbox>
        <small>仅限支持 systemd 的独立业务单元。每次尝试都需预演和人工审批。若启动后同一实例持续未监听验证端口，会停止该实例。请确认端口由主进程直接监听，通常能在 15 秒内就绪。</small>
      </div>
      <div v-if="changed || replacesTarget" class="entire warning">
        {{ changed ? "资产或拓扑已经更新，请关闭后重新编辑。" : "更换监测目标会清除该服务的状态、事件和修复明细。原有审计仍会保留。" }}
      </div>
    </n-form>
    <template #footer>
      <div class="editor-actions">
        <n-popconfirm v-if="existing" positive-text="移除登记" negative-text="取消" @positive-click="remove(existing)">
          <template #trigger><n-button type="error" text :disabled="saving || changed">移除登记</n-button></template>
          将移除此服务的监测与修复记录。相关依赖会标为待核实，远端不会发生改动。
        </n-popconfirm>
        <span style="flex:1" /><n-button :disabled="saving" @click="emit('close')">取消</n-button>
        <n-button type="primary" :disabled="!valid" :loading="saving" @click="save">{{ replacesTarget ? "确认更换并保存" : "保存服务" }}</n-button>
      </div>
    </template>
  </n-modal>
</template>
<style scoped>
.service-form { display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:12px; }
.entire { grid-column:1/-1; }
.service-form small { color:var(--muted);font-size:12px; }
.consent { display:grid; gap:6px; background:var(--field); padding:12px; border-radius:8px; }
.warning { color:var(--warning);font-size:13px; }
.editor-actions { display:flex;gap:8px;align-items:center; }
</style>
