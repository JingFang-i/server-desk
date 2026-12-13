<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { NButton, NIcon, NPopconfirm, NSelect, NSwitch, useMessage } from "naive-ui";
import { MoonOutline, TrashOutline } from "@vicons/ionicons5";
import {
  CHIME_OPTIONS, alertChime, alertPreferences, chimeBusy, importChime,
  loadAlertChime, loadAlertPreferences, previewAlertChime, removeChime,
  selectedChime, setQuietHours, type AlertKind,
} from "../alert";

const message = useMessage();
const loading = ref(false);
const rows: { kind: AlertKind; label: string; hint: string }[] = [
  { kind: "approval", label: "审批", hint: "未处理时每 30 秒再提醒，免打扰期间也会响。" },
  { kind: "failure", label: "执行失败", hint: "选择音效后开启失败提醒。" },
  { kind: "disconnect", label: "连接中断", hint: "仅提醒意外断线，主动断开不打扰。" },
];

const quiet = computed(() => alertPreferences.value?.quiet);
const quietHint = computed(() => {
  const schedule = quiet.value;
  if (!schedule?.enabled) return "按本机时间暂停失败和断线提醒。";
  if (schedule.start === schedule.end) return "起止时间相同，全天只保留审批提醒。";
  return schedule.start > schedule.end ? "跨天生效。此时段只保留审批提醒。" : "此时段只保留审批提醒。";
});

function options(kind: AlertKind) {
  const all = CHIME_OPTIONS.map(option => {
    if (kind !== "approval" && option.value === "bell") return { ...option, label: "自行车铃" };
    return option;
  });
  if (kind !== "approval") all.unshift({ value: "off", label: "关闭提醒" });
  if (alertPreferences.value?.custom[kind]) all.push({ value: "custom", label: "自定义音效" });
  return all;
}

async function load() {
  loading.value = true;
  try {
    await Promise.all([loadAlertChime(), loadAlertPreferences()]);
  } finally {
    loading.value = false;
  }
}
onMounted(load);

async function run(action: Promise<void>) {
  try {
    await action;
  } catch (e) {
    message.error(e instanceof Error ? e.message : "提醒设置未保存，请重试");
  }
}

function chooseFile(event: Event, kind: AlertKind) {
  const input = event.target as HTMLInputElement;
  const file = input.files?.[0];
  input.value = "";
  if (file) void run(importChime(kind, file));
}

async function changeTime(event: Event, edge: "start" | "end") {
  const input = event.target as HTMLInputElement;
  if (input.value) await run(setQuietHours({ [edge]: input.value }));
  if (quiet.value) input.value = quiet.value[edge];
}
</script>

<template>
  <div class="alert-sounds">
    <div v-if="loading || (!alertChime && chimeBusy)" class="hint" role="status">正在读取提醒设置…</div>
    <div v-else-if="!alertChime || !alertPreferences" class="controls">
      <span role="alert">未能加载提醒设置</span>
      <n-button size="small" @click="load">重试</n-button>
    </div>
    <template v-else>
      <div v-for="row in rows" :key="row.kind" class="sound-row" :data-alert-kind="row.kind">
        <div>
          <strong>{{ row.label }}</strong>
          <div class="hint">{{ row.hint }}</div>
        </div>
        <div class="controls">
          <n-select size="small" :aria-label="row.label + '提示音'" class="chime-selection"
            :value="selectedChime(row.kind)" :options="options(row.kind)" :disabled="chimeBusy"
            @update:value="preview => run(previewAlertChime(preview, row.kind))" />
          <n-button size="small" :disabled="chimeBusy || selectedChime(row.kind) === 'off'"
            @click="run(previewAlertChime(undefined, row.kind))">试听</n-button>
          <label class="choose" :class="{ disabled: chimeBusy }">
            {{ alertPreferences.custom[row.kind] ? "更换" : "导入" }}
            <input type="file" accept=".mp3,.wav,audio/mpeg,audio/wav" :disabled="chimeBusy"
              :aria-label="'导入' + row.label + '音效'" @change="chooseFile($event, row.kind)" />
          </label>
          <n-popconfirm v-if="alertPreferences.custom[row.kind]" positive-text="移除" negative-text="取消"
            @positive-click="run(removeChime(row.kind))">
            <template #trigger>
              <n-button size="small" class="remove-audio" quaternary :aria-label="'移除' + row.label + '音效'" :disabled="chimeBusy"
                title="移除自定义音效"><n-icon :component="TrashOutline" /></n-button>
            </template>
            移除{{ row.label }}的自定义音效？原文件会保留。
          </n-popconfirm>
          <span v-else class="placeholder" aria-hidden="true"></span>
        </div>
      </div>
      <div class="hint import-hint">
        选择后自动保存并试听。可导入 5 MB、60 秒以内的 MP3 或 WAV，仅在本机保留前 8 秒。
      </div>
      <div v-if="quiet" class="sound-row quiet">
        <div>
          <strong><n-icon :component="MoonOutline" aria-hidden="true" />免打扰</strong>
          <div class="hint">{{ quietHint }}</div>
        </div>
        <div class="controls">
          <template v-if="quiet.enabled">
            <input type="time" aria-label="免打扰开始时间" :value="quiet.start" :disabled="chimeBusy"
              @change="changeTime($event, 'start')" />
            <span class="hint">至</span>
            <input type="time" aria-label="免打扰结束时间" :value="quiet.end" :disabled="chimeBusy"
              @change="changeTime($event, 'end')" />
          </template>
          <n-switch aria-label="启用免打扰" :value="quiet.enabled" :disabled="chimeBusy"
            @update:value="enabled => run(setQuietHours({ enabled }))" />
        </div>
      </div>
    </template>
  </div>
</template>

<style scoped>
.alert-sounds { color: var(--emphasis); border-bottom: 1px solid var(--line-soft); }
.sound-row, .controls, strong { display: flex; align-items: center; gap: 8px; }
.sound-row { justify-content: space-between; padding: 11px 0; gap: 14px; }
.sound-row + .sound-row { border-top: 1px solid var(--line-soft); }
strong { font-weight: 500; gap: 5px; }
.hint { color: var(--muted); font-size: 12px; line-height: 1.6; }
strong + .hint { margin-top: 3px; }
.import-hint { padding: 1px 0 12px; }
.controls { flex-shrink: 0; flex-wrap: wrap; max-width: 100%; }
.chime-selection { width: 160px; }
.placeholder, .remove-audio { width: 30px; }
.choose {
  position: relative; display: inline-grid; place-items: center; cursor: pointer;
  border: 1px solid var(--control-line); border-radius: var(--radius-control);
  min-width: 48px; height: 28px; color: var(--text); font-size: 13px;
}
.choose input { position: absolute; inset: 0; opacity: 0; width: 100%; height: 100%; cursor: pointer; }
.choose:not(.disabled):hover { color: var(--accent); border-color: currentColor; }
.choose.disabled, input:disabled { cursor: not-allowed; opacity: 0.5; }
.choose:focus-within, input[type=time]:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.quiet { padding: 12px; margin: 0 0 12px; border-radius: var(--radius-control); background: var(--canvas); }
.quiet strong .n-icon { color: var(--accent); }
input[type=time] {
  min-width: 0; font: 13px var(--mono); padding: 4px 7px; color: var(--text);
  background: var(--field); border: 1px solid var(--control-line); border-radius: var(--radius-control);
}
@container (max-width: 656px) {
  .sound-row { flex-wrap: wrap; gap: 8px; }
  .controls { width: 100%; }
  .placeholder { display: none; }
  .chime-selection { flex: 1; min-width: 130px; }
  .quiet .controls { width: auto; }
}
</style>
