<script setup lang="ts">
import { computed, onBeforeUnmount, onDeactivated, ref, shallowRef } from "vue";
import { NButton, NIcon, NModal, useMessage } from "naive-ui";
import { TrashOutline } from "@vicons/ionicons5";
import { api, type HistoryPreview, type HistoryScope } from "../api";

const props = defineProps<{ scope: HistoryScope; disabled: boolean }>();
const emit = defineEmits<{ cleared: [] }>();
const message = useMessage();
const visible = ref(false);
const busy = ref(false);
const error = ref("");
const preview = shallowRef<HistoryPreview>();
const snapshot = shallowRef<HistoryScope>();
const title = computed(() => props.scope.changesOnly ? "清理变更记录" : "清理审计日志");
const filtered = computed(() => Object.entries(snapshot.value ?? {}).some(([key, value]) =>
  key !== "changesOnly" && !!value && (!["source", "action", "session"].includes(key) || value !== "all")));
let version = 0;

function close() {
  ++version;
  visible.value = false;
  snapshot.value = preview.value = undefined;
  error.value = "";
}
onDeactivated(close);
onBeforeUnmount(close);

async function open() {
  if (props.disabled || busy.value) return;
  const run = ++version;
  visible.value = true;
  error.value = "";
  preview.value = undefined;
  snapshot.value = { ...props.scope };
  try {
    const result = await api.historyPreview(snapshot.value);
    if (run === version) preview.value = result;
  } catch {
    if (run === version) error.value = "无法统计清理范围，请刷新后重试。";
  }
}

async function clear() {
  if (!visible.value || !preview.value?.count || busy.value || !snapshot.value) return;
  const run = version;
  busy.value = true;
  try {
    const count = await api.clearHistory(snapshot.value, preview.value);
    close();
    message.success(`已清理 ${count} 条${props.scope.changesOnly ? "变更记录" : "审计日志"}`);
    emit("cleared");
  } catch {
    if (run === version) {
      preview.value = undefined;
      error.value = "未能完成清理，请重新核对范围或解锁后重试。";
    }
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <n-button :disabled="disabled || busy" :aria-label="title" @click="open">
    <template #icon><n-icon :component="TrashOutline" /></template>
    清理
  </n-button>
  <n-modal :show="visible" preset="card" :title="title" style="width:min(420px,92vw)"
    :closable="!busy" :mask-closable="false" :close-on-esc="!busy" @update:show="v => { if (!v && !busy) close(); }">
    <div class="cleanup-info">
      <p v-if="error" role="alert">{{ error }}</p>
      <p v-else-if="!preview" role="status">正在核对清理范围…</p>
      <p v-else-if="!preview.count">当前范围内没有可以清理的记录。</p>
      <template v-else>
        <p>将永久删除{{ filtered ? "当前筛选下" : "" }}所有页面的
          <b>{{ preview.count }} 条{{ scope.changesOnly ? "变更事件" : "审计日志" }}</b>。</p>
        <p v-if="scope.changesOnly">这些事件也会从审计日志中移除。写入前备份仍可用于回滚。</p>
        <p v-else-if="preview.changes">其中 {{ preview.changes }} 条也会从变更记录中移除。写入前备份会保留。</p>
        <p class="hint">保留执行中的 MCP 调用和预览后新增的记录。清理完成后，审计日志将新增一条清理记录。</p>
      </template>
      <footer>
        <n-button :disabled="busy" @click="close">取消</n-button>
        <n-button v-if="error" @click="open">重新核对</n-button>
        <n-button v-else type="error" :disabled="!preview?.count" :loading="busy" @click="clear">确认清理</n-button>
      </footer>
    </div>
  </n-modal>
</template>

<style scoped>
.cleanup-info { display: grid; gap: 12px; }
p { margin: 0; line-height: 1.65; }
b, [role=alert] { color: var(--danger); }
.hint { margin: 0; color: var(--muted); font-size: 13px; }
footer { display: flex; justify-content: flex-end; gap: 10px; margin-top: 6px; }
</style>
