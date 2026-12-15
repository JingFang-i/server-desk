<script setup lang="ts">
import { computed, ref } from "vue";
import { NButton, NCard, NIcon, NSwitch, useMessage } from "naive-ui";
import { LayersOutline } from "@vicons/ionicons5";
import { api, type FloatMode, type FloatPreferences } from "../api";
import { useFloatEnabled, useFloatPreferences } from "../floatPreferences";
import PelicanPet from "./PelicanPet.vue";
import PelicanHead from "./PelicanHead.vue";
import PelicanRide from "./PelicanRide.vue";

const message = useMessage();
const { enabled, setEnabled } = useFloatEnabled(() => message.error("未能读取鹈鹕开关，请重新打开设置"));
const { preferences, save } = useFloatPreferences(() => message.error("未能读取鹈鹕显示模式，请重新打开设置"));
const draft = ref<number | null>(null);
const opacity = computed(() => draft.value ?? preferences.value.opacity);
const saving = ref(false);
const opening = ref(false);
const mac = /Mac/i.test(navigator.platform);
const windows = /^Win/i.test(navigator.platform);
const trayHint = mac ? "点击菜单栏里的鹈鹕" : windows ? "点击任务栏通知区域里的鹈鹕" : "从托盘菜单选择「查看鹈鹕动态」";
const modes: { id: FloatMode; title: string; detail: string }[] = [
  { id: "tray", title: "系统托盘", detail: "只显示状态图标" },
  { id: "pet", title: "透明桌宠", detail: "平时穿透，审批时可点" },
  { id: "classic", title: "经典悬浮窗", detail: "可拖动的互动桌宠" },
];

async function update(patch: Partial<FloatPreferences> | boolean) {
  saving.value = true;
  try {
    if (typeof patch === "boolean") await setEnabled(patch);
    else await save(patch);
  } catch (error) {
    message.error(String(error).includes("穿透")
      ? "无法启用透明桌宠，请检查系统是否支持点击穿透，或选择其他模式"
      : "鹈鹕显示设置未保存，请重试");
  } finally {
    draft.value = null;
    saving.value = false;
  }
}

async function openPanel() {
  opening.value = true;
  try {
    await api.toggleFloatPanel();
  } catch {
    message.error("无法打开鹈鹕动态，请重新开启鹈鹕显示后再试");
  } finally {
    opening.value = false;
  }
}
</script>

<template>
  <n-card size="small">
    <template #header>
      <h2 class="title"><n-icon :component="LayersOutline" aria-hidden="true" />鹈鹕显示</h2>
    </template>
    <template #header-extra>
      <n-switch :value="enabled === true" aria-label="启用鹈鹕显示" :disabled="saving || enabled === null"
        @update:value="update" />
    </template>
    <div class="modes" role="group" aria-label="鹈鹕显示模式">
      <button v-for="mode in modes" :key="mode.id" type="button" class="mode"
        :aria-pressed="mode.id === preferences.mode" :disabled="saving"
        @click="mode.id !== preferences.mode && update({ mode: mode.id })">
        <span class="preview" :class="[mode.id, { windows }]" aria-hidden="true">
          <span class="code"></span>
          <span v-if="mode.id === 'classic'" class="mini" :style="{ opacity: opacity / 100 }">
            <PelicanRide task="terminal" :riding="true" :busy="false" :answering="false" :urgent="false"
              :nodding="false" :vocalizing="false" :ringing="false" />
            <span>●　命令执行中</span>
          </span>
          <span v-else class="avatar" :style="{ opacity: mode.id === 'tray' ? 1 : opacity / 100 }">
            <PelicanPet v-if="mode.id === 'pet'" task="idle" />
            <template v-else>
              <svg viewBox="-20 -22 76 56" width="30" fill="none"><PelicanHead task="terminal" /></svg>
              <span class="indicator"></span>
            </template>
          </span>
        </span>
        <span class="copy">
          <strong>{{ mode.title }}</strong>
          <span>{{ mode.detail }}</span>
        </span>
      </button>
    </div>

    <div class="line help">
      <p v-if="enabled === false">已关闭鹈鹕。可预先选择显示模式，下次开启时生效。</p>
      <p v-else-if="preferences.mode === 'classic'">点鹈鹕打招呼，点车铃听铃声，拖到屏幕边缘收起。点嘴边的气泡可直接审批。</p>
      <p v-else-if="preferences.mode === 'pet'">鹈鹕平时停在自行车上，有任务时骑车出发。点嘴边的气泡核对命令并审批，收起后恢复穿透。</p>
      <p v-else>{{ trayHint }}，查看任务、审批和近期活动。</p>
      <n-button size="small" secondary type="primary" :loading="opening" :disabled="saving || !enabled"
        @click="openPanel">查看鹈鹕动态</n-button>
    </div>

    <template v-if="preferences.mode !== 'tray'">
      <div class="setting">
        <div class="line">
          <label for="float-opacity">不透明度</label>
          <output for="float-opacity">{{ opacity }}%</output>
        </div>
        <input id="float-opacity" type="range" min="20" max="100" step="5"
          :disabled="saving" :value="opacity" :aria-valuetext="opacity + '%'"
          @input="draft = ($event.target as HTMLInputElement).valueAsNumber"
          @change="update({ opacity: ($event.target as HTMLInputElement).valueAsNumber })" />
        <p v-if="preferences.mode === 'pet'">
          没有审批气泡时，点击会落在下方窗口。{{ mac || windows ? '靠近时鹈鹕会淡出。' : '桌面环境允许读取鼠标位置时，靠近会淡出。' }}
        </p>
        <p v-else>数值越小，越能看清下方窗口。鼠标移入时暂时恢复清晰。</p>
      </div>
      <div class="line setting">
        保持置顶
        <n-switch :value="preferences.alwaysOnTop" aria-label="保持置顶" :disabled="saving"
          @update:value="update({ alwaysOnTop: $event })" />
      </div>
      <div v-if="preferences.mode === 'classic'" class="line setting">
        <div>
          空闲 30 秒后缩小桌宠
          <p>平时背景透明，鼠标移入、执行任务或收到审批时恢复大小。</p>
        </div>
        <n-switch :value="preferences.autoCompact" aria-label="空闲 30 秒后缩小桌宠" :disabled="saving"
          @update:value="update({ autoCompact: $event })" />
      </div>
      <n-button size="small" class="reset" quaternary :disabled="saving || (preferences.opacity === 100 &&
        preferences.alwaysOnTop && (preferences.mode === 'pet' || preferences.autoCompact))"
        @click="update({ opacity: 100, alwaysOnTop: true, ...(preferences.mode === 'classic' && { autoCompact: true }) })">
        恢复默认显示
      </n-button>
    </template>
  </n-card>
</template>

<style scoped>
.title, .line { display: flex; align-items: center; gap: 10px; }
.title { margin: 0; font-size: 16px; font-weight: 600; }
.title .n-icon { color: var(--accent); font-size: 19px; }
.modes { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 12px; }
.mode {
  display: grid; align-content: start; overflow: hidden; background: var(--field); text-align: left;
  padding: 0; color: var(--text); border: 1px solid var(--control-line); border-radius: 10px;
  transition: border-color var(--motion-fast), background var(--motion-fast);
}
.mode:not(:disabled) { cursor: pointer; }
.mode:hover { border-color: var(--accent-hover); }
.mode:focus-visible { outline-offset: 2px; }
.mode[aria-pressed="true"] { border-color: var(--accent); background: var(--accent-soft); }
.copy { padding: 10px 12px; }
.copy strong { display: flex; justify-content: space-between; gap: 6px; align-items: center; font-weight: 600; }
.copy strong::after {
  content: ""; flex: none; width: 10px; height: 10px; border-radius: 50%;
  background: var(--field); border: 2px solid var(--control-line);
}
.mode[aria-pressed="true"] strong::after {
  border-color: var(--accent); background: var(--accent); box-shadow: inset 0 0 0 2px var(--ink);
}
.copy > span, p { margin: 0; color: var(--muted); font-size: 12px; }
.mode[aria-pressed="true"] .copy > span { color: var(--emphasis); }
.preview {
  height: 94px; position: relative; overflow: hidden; isolation: isolate; pointer-events: none;
  background: radial-gradient(ellipse at top right, #446f8d, transparent 75%), #203752;
}
.code {
  position: absolute; left: 9%; top: 16%; width: 82%; height: 78%; border-radius: 5px; background: #142233;
  box-shadow: inset 0 9px #25394f, 0 2px 4px #091b3038;
}
.code::before, .code::after {
  content: ""; position: absolute; height: 3px; top: 18px; left: 10%; width: 46%; border-radius: 3px;
  background: #426991; box-shadow: 6px 16px #36536f, 0 32px #36536f;
}
.code::after { top: 26px; width: 26%; background: #467577; box-shadow: 10px 16px #386865; }
.avatar { display: flex; align-items: center; position: absolute; }
.tray .avatar {
  inset: 0 0 auto; height: 29px; background: #132338eb; justify-content: flex-end; gap: 4px; padding-right: 10%;
}
.tray.windows .avatar { inset: auto 0 0; }
.indicator { width: 6px; height: 6px; border-radius: 50%; background: var(--accent); }
.pet .avatar { bottom: 12%; right: 13%; }
.pet .desktop-pet { width: 66px; height: 54px; }
.mini {
  position: absolute; right: 8%; bottom: 8%; width: min(112px, 92%); background: #101d30;
  border: 1px solid #506381; border-radius: 8px; overflow: hidden;
}
.mini .ride { height: auto; aspect-ratio: 216 / 104; }
.mini span { display: block; color: #83caff; font-size: 10px; padding: 2px 6px; }
.mode:not(:hover, :focus-visible) .preview :deep(*) { animation-play-state: paused !important; }
@media (prefers-reduced-motion: reduce) {
  .preview :deep(*) { animation: none !important; }
}
.line { justify-content: space-between; color: var(--emphasis); }
.help { margin-top: 14px; flex-wrap: wrap; }
.setting { border-top: 1px solid var(--line-soft); padding-top: 12px; margin-top: 12px; }
output { color: var(--accent); font: 13px var(--mono); }
input { display: block; width: 100%; margin: 8px 0; accent-color: var(--accent); cursor: pointer; }
.reset { display: flex; margin: 12px 0 0 auto; }
@container (max-width: 515px) {
  .modes { grid-template-columns: 1fr; gap: 8px; }
  .mode { grid-template-columns: 100px 1fr; align-items: center; }
  .preview { height: 72px; }
  .mini span { display: none; }
}
</style>
