<script setup lang="ts">
import { computed, ref } from "vue";
import { NButton, useMessage } from "naive-ui";
import { api } from "../api";
import { sizeLabel, toolLabel, type ActivityItem } from "../stores/activity";
const props = defineProps<{ task: ActivityItem }>();
const message = useMessage();
const cancelling = ref(false);
const percent = computed(() => props.task.total ? Math.min(100, Math.floor(100 * (props.task.bytes ?? 0) / props.task.total)) : undefined);
async function cancel() {
  cancelling.value = true;
  try {
    if (!await api.sftpCancel(props.task.id)) {
      message.info("任务已结束或正在提交文件");
      cancelling.value = false;
    }
  } catch {
    message.error("取消请求未送达");
    cancelling.value = false;
  }
}
</script>
<template>
  <div class="transfer">
    <span>{{ toolLabel(task) }} · {{ sizeLabel(task.bytes ?? 0) }}<template v-if="task.total"> / {{ sizeLabel(task.total) }}</template></span>
    <progress :value="percent" max="100" aria-label="传输进度" />
    <span>{{ percent === undefined ? "准备中" : percent + "%" }}</span>
    <n-button size="tiny" secondary :loading="cancelling" @click="cancel">取消传输</n-button>
  </div>
</template>
<style scoped>
.transfer { display: flex; align-items: center; gap: 10px; padding: 12px 0; color: var(--emphasis); font-size: 12px; flex-wrap: wrap; }
progress { min-width: 60px; flex: 1; height: 6px; accent-color: var(--accent); }
</style>
