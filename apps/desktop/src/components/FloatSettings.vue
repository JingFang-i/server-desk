<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { NButton, NCard, NIcon, NSwitch, useMessage } from "naive-ui";
import { LayersOutline } from "@vicons/ionicons5";
import { api, type FloatPreferences } from "../api";
import { useFloatPreferences } from "../floatPreferences";
import PelicanRide from "./PelicanRide.vue";

const message = useMessage();
const { preferences, save } = useFloatPreferences();
const draft = ref<number | null>(null);
const enabled = ref<boolean | null>(null);
const saving = ref(false);
let stop: UnlistenFn | undefined;
let disposed = false;

onMounted(async () => {
  stop = await listen<boolean>("float-enabled", ({ payload }) => { enabled.value = payload; })
    .catch(() => undefined);
  if (disposed) return stop?.();
  const current = await api.getFloatEnabled().catch(() => null);
  if (enabled.value === null) enabled.value = current;
});
onUnmounted(() => {
  disposed = true;
  stop?.();
});

async function update(patch: Partial<FloatPreferences> | boolean) {
  saving.value = true;
  try {
    if (typeof patch === "boolean") {
      await api.setFloatEnabled(patch);
      enabled.value = patch;
    } else {
      await save(patch);
    }
  } catch {
    message.error("悬浮窗设置未保存，请重试");
  } finally {
    draft.value = null;
    saving.value = false;
  }
}
</script>

<template>
  <n-card size="small">
    <template #header>
      <h2 class="title"><n-icon :component="LayersOutline" />鹈鹕悬浮窗</h2>
    </template>
    <template #header-extra>
      <n-switch :value="enabled === true" aria-label="显示鹈鹕悬浮窗" :disabled="saving"
        @update:value="update" />
    </template>
    <div class="panel">
      <div class="preview" aria-hidden="true">
        <div class="mini" :style="{ opacity: (draft ?? preferences.opacity) / 100 }">
          <PelicanRide :riding="false" :busy="false" :answering="false" :urgent="false"
            :nodding="false" :vocalizing="false" :ringing="false" />
          <span>●　鹈鹕待命</span>
        </div>
      </div>
      <div class="options">
        <div class="line">
          <label for="float-opacity">不透明度</label>
          <output for="float-opacity">{{ draft ?? preferences.opacity }}%</output>
        </div>
        <input id="float-opacity" type="range" min="20" max="100" step="5"
          :disabled="saving" :value="draft ?? preferences.opacity"
          :aria-valuetext="(draft ?? preferences.opacity) + '%'"
          @input="draft = ($event.target as HTMLInputElement).valueAsNumber"
          @change="update({ opacity: ($event.target as HTMLInputElement).valueAsNumber })" />
        <p>数值越小，越能看清下方窗口。鼠标移入时暂时恢复清晰。</p>
        <div class="line pin">
          保持置顶
          <n-switch :value="preferences.alwaysOnTop" aria-label="保持置顶" :disabled="saving"
            @update:value="update({ alwaysOnTop: $event })" />
        </div>
        <div class="line pin">
          空闲 30 秒后收起背景
          <n-switch :value="preferences.autoCompact" aria-label="空闲 30 秒后收起背景" :disabled="saving"
            @update:value="update({ autoCompact: $event })" />
        </div>
        <p>只留鹈鹕头像，鼠标移入、执行任务或收到审批时自动展开。</p>
      </div>
    </div>
    <div class="line help">
      <p>右键鹈鹕可快速调整。点车后包定位服务器，拖到屏幕边缘可收起。</p>
      <n-button size="small" quaternary :disabled="saving || (preferences.opacity === 100 && preferences.alwaysOnTop && preferences.autoCompact)"
        @click="update({ opacity: 100, alwaysOnTop: true, autoCompact: true })">恢复默认显示</n-button>
    </div>
  </n-card>
</template>

<style scoped>
.title, .line { display: flex; align-items: center; gap: 10px; }
.title { margin: 0; font-size: 16px; font-weight: 600; }
.title .n-icon { color: var(--accent); font-size: 19px; }
.panel { display: grid; grid-template-columns: 182px minmax(0, 1fr); gap: 20px; color: var(--emphasis); }
.preview {
  display: grid; place-items: center; border-radius: 10px; padding: 12px;
  background: repeating-conic-gradient(#2e3b50 0 25%, #253044 0 50%) 50% / 16px 16px;
}
.mini { width: 146px; background: #101d30; border: 1px solid #506381; border-radius: 12px; overflow: hidden; }
.mini .ride { height: 70px; }
.mini :deep(*) { animation: none !important; }
.mini span { display: block; color: var(--accent); font-size: 11px; padding: 5px 10px; }
.options { align-self: center; }
.line { justify-content: space-between; }
output { color: var(--accent); font: 13px var(--mono); }
input { display: block; width: 100%; margin: 8px 0; accent-color: var(--accent); cursor: pointer; }
p { margin: 0; color: var(--muted); font-size: 12px; }
.pin, .help { border-top: 1px solid var(--line-soft); padding-top: 12px; margin-top: 12px; }
@container (max-width: 490px) {
  .panel { grid-template-columns: 1fr; gap: 12px; }
  .help { flex-wrap: wrap; }
}
</style>
