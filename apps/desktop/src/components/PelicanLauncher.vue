<script setup lang="ts">
import { onMounted, onUnmounted } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useMessage } from "naive-ui";
import { api } from "../api";
import { useFloatEnabled } from "../floatPreferences";
import PelicanHead from "./PelicanHead.vue";

// 没有托盘宿主或图标被系统折叠时，仍可从工作区直接叫出鹈鹕。
const message = useMessage();
const { enabled } = useFloatEnabled();
let stop: UnlistenFn | undefined;
let disposed = false;
onMounted(async () => {
  stop = await listen("pelican-menu-error", () => {
    message.error("鹈鹕菜单操作失败，请在设置中检查显示模式");
  }).catch(() => undefined);
  if (disposed) stop?.();
});
onUnmounted(() => {
  disposed = true;
  stop?.();
});

function show() {
  void api.toggleFloatPanel().catch(() => message.error("暂时无法打开鹈鹕，请在设置中检查显示模式"));
}
</script>

<template>
  <button v-if="enabled" type="button" class="call-pelican" title="唤出鹈鹕" aria-label="唤出鹈鹕" @click="show">
    <svg viewBox="-20 -22 76 56" aria-hidden="true">
      <path d="M-13 30 Q-10 22 -9 10 L7 12 Q7 24 0 31" fill="#ffefd1" stroke="#283b40" stroke-width="2" />
      <path d="M-9 16 Q-2 20 5 16 L3 22 Q-2 23 -10 21Z" fill="#d6664f" />
      <PelicanHead />
    </svg>
  </button>
</template>

<style scoped>
.call-pelican {
  display: grid; place-items: center; padding: 0; background: transparent;
  width: 36px; height: 32px; border: none; border-radius: 8px; cursor: pointer;
}
.call-pelican svg { width: 30px; transition: transform .2s ease; }
.call-pelican:hover { background: var(--line-soft); }
.call-pelican:hover svg { transform: rotate(-8deg) translateY(-2px); }
</style>
