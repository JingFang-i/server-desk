<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { NButton, NCheckbox, NIcon, NInput, NSelect, NTooltip } from "naive-ui";
import { ArrowForwardOutline, FlashOutline, InformationCircleOutline } from "@vicons/ionicons5";
import { directions, type Desk, type Focus } from "../../api/workbench";
import { interpret, type Intent } from "../../api/intent";
import { serverOptions } from "./presentation";

const props = defineProps<{ data: Desk; initial: { ids: string[]; focus: Focus }; busy: boolean }>();
const emit = defineEmits<{ submit: [goal: Intent, model: boolean]; settings: [] }>();
const raw = ref("");
const selected = ref<string[]>([]);
const focus = ref<Focus>("general");
const useModel = ref(false);
const manualScope = ref(false);
const manualFocus = ref(false);
const focusOptions = Object.entries(directions).map(([value,label]) => ({ value, label }));
const options = computed(() => serverOptions(props.data));
const open = computed(() => new Set(props.data.cases.filter(i => !i.resolvedAt).map(i => i.serverId)).size);
const suggestions = computed(() => [
  open.value ? "排查异常主机" : "检查负载和排队",
  "检查磁盘余量", "看看今天的事件", "查看服务依赖", "复核处理结果",
]);
const parsed = computed(() => interpret(raw.value, props.data, selected.value));
const operation = computed(() => {
  const task = { ...parsed.value };
  if (manualScope.value || !raw.value.trim()) task.ids = selected.value;
  if (manualScope.value) task.explicit = true;
  if (manualFocus.value || !raw.value.trim()) task.focus = focus.value;
  if (manualScope.value && task.service && !task.ids.includes(task.service.config.serverId)) task.service = undefined;
  return task;
});
const ids = computed(() => operation.value.ids);
const live = computed(() => operation.value.target === "investigate");
const targetLabel = computed(() => {
  const task = operation.value;
  return { investigate: "开始排查", incidents: "查看事件", topology: "查看拓扑", preview: task.service ? "只读预演" : "选择服务", duty: "查看值守", receipts: "查看修复" }[task.target];
});
const issue = computed(() => {
  if (parsed.value.error) return parsed.value.error;
  if (!live.value) return "";
  if (!ids.value.length) return parsed.value.explicit ? "没有符合条件的主机，请手动选择。" : "先选择要排查的主机，或在目标中写出主机名、分组名。";
  if (ids.value.length > 8) return "一次最多排查 8 台，请缩小范围。";
  if (props.data.active.some(a => a.servers.some(id => ids.value.includes(id)))) return "所选主机正在执行任务，可在下方查看进度。";
  return "";
});
function setScope(value: string[]) { manualScope.value = true; selected.value = value; }
function choose(value: Focus) { manualFocus.value = true; focus.value = value; }
function submit() {
  if (!issue.value && !props.busy) emit("submit", operation.value, useModel.value && live.value && props.data.modelReady);
}
function enter(e: KeyboardEvent) {
  if (e.isComposing || e.keyCode === 229 || e.repeat) return;
  e.preventDefault();
  // 未从文字识别目标时，不能因回车悄悄沿用上一次的主机。
  if (live.value && raw.value.trim() && !operation.value.explicit) return;
  submit();
}
watch(() => props.initial, initial => {
  raw.value = "";
  selected.value = initial.ids.slice();
  focus.value = initial.focus;
  manualFocus.value = false;
  manualScope.value = false;
}, { immediate: true });
watch(raw, () => { manualScope.value = false; manualFocus.value = false; });
watch(() => props.data, data => {
  if (!data.modelReady) useModel.value = false;
  selected.value = selected.value.filter(id => data.hosts.some(h => h.id === id));
});
</script>
<template>
  <section class="goal-composer" aria-label="排查目标">
    <div class="goal-top">
      <h2 class="ops-heading"><n-icon :component="FlashOutline" size="19" />这次要排查什么？</h2>
      <span class="ops-caption">已授权 {{ data.hosts.length }} 台<span v-if="data.excluded"> · 受限 {{ data.excluded }} 台</span></span>
    </div>
    <div class="prompt-field">
      <n-input v-model:value="raw" placeholder="例如，排查生产组的磁盘空间，或看看今天有哪些异常" clearable
        :maxlength="200" @keydown.enter="enter" />
    </div>
    <div class="presets">
      <button v-for="preset in suggestions" :key="preset" type="button" class="ops-chip" :class="{ chosen: raw === preset }" @click="raw = preset">{{ preset }}</button>
    </div>
    <div v-if="live" class="target-row">
      <n-select class="goal-hosts" aria-label="排查主机" multiple filterable clearable :max-tag-count="2"
        placeholder="选择主机，可多选" :value="ids" :options="options" @update:value="setScope" />
      <n-select class="focus-options" aria-label="排查方向" :value="operation.focus" :options="focusOptions" @update:value="choose" />
      <n-button type="primary" :disabled="!!issue || busy" :loading="busy" @click="submit">
        {{ targetLabel }}{{ ids.length ? " · " + ids.length + " 台" : "" }}
        <template #icon><n-icon :component="ArrowForwardOutline" /></template>
      </n-button>
    </div>
    <div class="goal-status">
      <div class="status-note">
        <span :class="{ 'ops-warning': !!issue && !!raw }" role="status">
          {{ issue || (live ? ((manualScope || !raw ? "按所选主机" : operation.reason) + " · 只读采集") : operation.target === "preview" ? operation.reason : "查阅本机记录，不连接服务器") }}
        </span>
      </div>
      <n-button v-if="!live" type="primary" :disabled="!!issue || busy" @click="submit">{{ targetLabel }}</n-button>
      <div v-else-if="data.modelReady" class="model">
        <n-checkbox v-model:checked="useModel">AI 排序</n-checkbox>
        <n-tooltip>
          <template #trigger><button type="button" aria-label="AI 排序会发送什么" class="ops-link"><n-icon :component="InformationCircleOutline" size="17" /></button></template>
          每台主机最多两轮研判。先发送前后两次的六项基线数值，如需复核再补充探针数值及异常服务数量。目标文本、主机标识、服务名和原始输出均留在本机。
        </n-tooltip>
      </div>
      <button v-else type="button" class="ops-link" @click="emit('settings')">配置研判模型</button>
    </div>
    <div v-if="live && operation.focus==='full'" class="ops-caption">四项深查会逐一核实计算排队、内存构成、根分区余量和系统服务状态。</div>
    <div v-if="live && raw.trim() && !operation.explicit && !issue" class="ops-caption">未从文字匹配到主机。请核对上方范围，点击「开始排查」确认。</div>
    <div v-if="live && useModel" class="ops-caption">每台最多两轮，向已配置的模型发送基线数值，必要时补充探针数值和异常服务数量。输入文字和主机标识仅在本机处理。</div>
  </section>
</template>
<style scoped>
.goal-composer {
  padding: 17px 19px 13px; background: radial-gradient(ellipse at 94% -35%, #244468 0, transparent 55%), var(--surface);
  border: 1px solid #324c6a; border-radius: var(--radius-panel); display:grid; gap:11px; min-width:0;
}
.goal-top,.goal-status,.model,.presets { display:flex; align-items:center; gap:8px; }
.goal-top,.goal-status { justify-content:space-between; }
.goal-top .n-icon { color:var(--accent); }
.goal-status { min-height:23px; color:var(--muted);font-size:12px; flex-wrap:wrap; }
.status-note { min-width:0;max-width:100%;overflow-wrap:anywhere; }
.presets { flex-wrap:wrap; gap:6px; }
.target-row { display:grid; grid-template-columns:minmax(0,1fr) 146px max-content; align-items:center; gap:8px; }
.model { flex:none;gap:4px; }
.model :deep(.n-checkbox) { font-size:12px; }
.goal-hosts,.prompt-field,.focus-options { min-width:0; }
.prompt-field :deep(.n-input) { --n-height:42px !important; font-size:15px; }
.prompt-field :deep(.n-input__input-el) { height:42px; }
@container (max-width: 640px) {
  .goal-composer { padding:12px; }
  .target-row { grid-template-columns:1fr max-content; }
  .goal-hosts { grid-column:1/-1; }
}
</style>
