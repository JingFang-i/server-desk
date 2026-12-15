<script setup lang="ts">
import { computed, onUnmounted, ref } from "vue";
import { NButton, NCheckbox, NInput, NModal, NSelect, useMessage } from "naive-ui";
import { eligible, healthApi, type HealthOverview } from "../api/health";

const props = defineProps<{ overview: HealthOverview }>();
const emit = defineEmits<{ close: []; saved: [] }>();
const message = useMessage();
const saving = ref(false);
const filter = ref("");
const options = [5, 15, 30, 60].map(value => ({ value, label: "每 " + value + " 分钟" }));
const interval = ref(options.some(o => o.value === props.overview.intervalMinutes) ? props.overview.intervalMinutes : 15);
const active = computed(() => props.overview.servers.filter(s => s.watch).map(s => s.id).sort());
const original = active.value;
const candidates = computed(() => props.overview.servers.filter(eligible));
const selected = ref(original.filter(id => candidates.value.some(server => server.id === id)));
const paused = original.length - selected.value.length;
const visible = computed(() => candidates.value.filter(server =>
  [server.name, server.group || "未分组"].join(" ").toLowerCase().includes(filter.value.trim().toLowerCase())));
const stale = computed(() => selected.value.some(id => !candidates.value.some(row => row.id === id))
  || original.join() !== active.value.join());
let disposed = false;
onUnmounted(() => { disposed = true; });

function toggle(id: string, checked: boolean) {
  if (checked && selected.value.length < 20) selected.value.push(id);
  if (!checked) selected.value = selected.value.filter(value => value !== id);
}

async function save() {
  if (stale.value || saving.value || (!props.overview.enabled && selected.value.length)) return;
  saving.value = true;
  try {
    await healthApi.watch([...selected.value], interval.value);
    if (disposed) return;
    message.success(selected.value.length ? "已保存值守设置" : "已停止自动值守");
    emit("saved");
  } catch {
    if (!disposed) message.error("保存失败，请检查主机权限并重试");
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <n-modal show preset="card" title="自动值守" size="small" style="width:min(520px,94vw)"
    :closable="!saving" :mask-closable="!saving" :close-on-esc="!saving" @update:show="value => !value && emit('close')">
    <div class="watch">
      <p>仅在应用运行、保险库已解锁且 AI 接入开启时巡检。基础值守不会调用模型或执行修复。新异常、升级、无法核实或恢复时会发送静音汇总，遵循免打扰设置。</p>
      <p v-if="original.length">重新保存后，AI 工作台的增强值守需要另行开启。</p>
      <div class="row">
        <strong>巡检间隔</strong>
        <n-select v-model:value="interval" :options="options" :disabled="saving" style="width:160px" />
      </div>
      <div class="row">
        <strong>值守主机 · {{ selected.length }} / 20</strong>
        <n-button text size="small" type="primary" :disabled="!selected.length || saving" @click="selected = []">清空选择</n-button>
      </div>
      <n-input v-if="candidates.length > 6" v-model:value="filter" size="small" clearable placeholder="筛选名称、分组" />
      <div class="choices">
        <n-checkbox v-for="row in visible" :key="row.id" :checked="selected.includes(row.id)"
          :disabled="saving || (!selected.includes(row.id) && (!overview.enabled || selected.length >= 20))"
          @update:checked="value => toggle(row.id, value)">
          {{ row.name }} <span>{{ row.group || "未分组" }}</span>
        </n-checkbox>
        <p v-if="!visible.length">{{ filter ? "没有匹配的主机" : "没有可值守的主机" }}</p>
      </div>
      <p v-if="stale && !saving" role="alert">值守范围已变化，请重新打开设置。</p>
      <p v-else-if="paused">{{ paused }} 台已受限的主机无法继续值守，保存时会将其移出值守范围。</p>
      <p v-else>仅显示允许 AI 且不属于严格分组的主机。修改资产后请核对值守范围。</p>
    </div>
    <template #footer>
      <div class="buttons">
        <n-button :disabled="saving" @click="emit('close')">取消</n-button>
        <n-button :type="selected.length ? 'primary' : 'warning'" :loading="saving"
          :disabled="stale || (!selected.length && !original.length) || (!!selected.length && !overview.enabled)" @click="save">
          {{ !selected.length && original.length ? "停止值守" : "保存值守" }}
        </n-button>
      </div>
    </template>
  </n-modal>
</template>

<style scoped>
.watch { display:grid; gap:12px; }
.row, .buttons { display:flex; align-items:center; justify-content:space-between; gap:10px; }
.buttons { justify-content:flex-end; }
p { font-size:13px; line-height:1.65; color:var(--muted); margin:0; }
p[role=alert] { color:var(--warning); }
.choices { display:grid; gap:10px; max-height:29vh; overflow:auto; padding:12px; background:var(--field); border-radius:var(--radius-control); }
.choices .n-checkbox { min-width:0; overflow-wrap:anywhere; }
.choices span { color:var(--muted); margin-left:6px; font-size:12px; }
</style>
