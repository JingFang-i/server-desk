<script setup lang="ts">
import { nextTick, onMounted, onUnmounted, ref } from "vue";
import { NIcon, useMessage } from "naive-ui";
import { ChevronDownOutline, LockClosedOutline, LogOutOutline, RefreshOutline } from "@vicons/ionicons5";
import { exit } from "@tauri-apps/plugin-process";

defineProps<{ unlocked: boolean }>();
const emit = defineEmits<{ check: []; lock: [] }>();
const message = useMessage();
const root = ref<HTMLElement>();
const trigger = ref<HTMLButtonElement>();
const menu = ref<HTMLElement>();
const open = ref(false);

function items() {
  return Array.from(menu.value?.querySelectorAll<HTMLButtonElement>("button:enabled") ?? []);
}

async function show(last = false) {
  open.value = true;
  await nextTick();
  const buttons = items();
  buttons[last ? buttons.length - 1 : 0]?.focus();
}

function close(restoreFocus = false) {
  open.value = false;
  if (restoreFocus) trigger.value?.focus();
}

function navigate(event: KeyboardEvent) {
  const buttons = items();
  const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
  switch (event.key) {
    case "ArrowDown": buttons[(index + 1) % buttons.length]?.focus(); break;
    case "ArrowUp": buttons[(index - 1 + buttons.length) % buttons.length]?.focus(); break;
    case "Home": buttons[0]?.focus(); break;
    case "End": buttons[buttons.length - 1]?.focus(); break;
    case "Escape": close(true); break;
    case "Tab":
      // 让浏览器从触发按钮继续正常的 Tab / Shift+Tab 顺序。
      close(true);
      return;
    default: return;
  }
  event.preventDefault();
}

function outside(event: PointerEvent) {
  if (open.value && event.target instanceof Node && !root.value?.contains(event.target)) close();
}

async function select(action: "check" | "lock" | "exit") {
  close(true);
  if (action === "check") emit("check");
  if (action === "lock") emit("lock");
  if (action === "exit") {
    try { await exit(0); } catch (error) { message.error(`退出失败：${String(error)}`); }
  }
}

function onFocusOut(event: FocusEvent) {
  if (event.relatedTarget instanceof Node && !root.value?.contains(event.relatedTarget)) close();
}

function blur() { close(); }
onMounted(() => {
  document.addEventListener("pointerdown", outside);
  window.addEventListener("blur", blur);
});
onUnmounted(() => {
  document.removeEventListener("pointerdown", outside);
  window.removeEventListener("blur", blur);
});
</script>

<template>
  <div ref="root" class="app-menu" @focusout="onFocusOut">
    <button ref="trigger" class="menu-trigger" type="button" aria-haspopup="menu" aria-label="应用菜单"
      :aria-expanded="open" :aria-controls="open ? 'win-app-menu' : undefined"
      @click="open ? close() : show()" @keydown.down.prevent="show()" @keydown.up.prevent="show(true)">
      菜单 <n-icon :component="ChevronDownOutline" :size="14" aria-hidden="true" />
    </button>
    <div v-if="open" id="win-app-menu" ref="menu" class="menu-panel" role="menu" aria-label="应用菜单" @keydown="navigate">
      <button type="button" role="menuitem" tabindex="-1" @click="select('check')">
        <n-icon :component="RefreshOutline" />检查更新<kbd>Ctrl U</kbd>
      </button>
      <button type="button" role="menuitem" tabindex="-1" :disabled="!unlocked" @click="select('lock')">
        <n-icon :component="LockClosedOutline" />锁定保险库<kbd>Ctrl L</kbd>
      </button>
      <div class="separator" role="separator" />
      <button type="button" role="menuitem" tabindex="-1" @click="select('exit')">
        <n-icon :component="LogOutOutline" />退出 ServerDesk
      </button>
    </div>
  </div>
</template>

<style scoped>
.app-menu { position: relative; flex: none; }
.menu-trigger, .menu-panel button { display: flex; align-items: center; gap: 9px; color: var(--text); cursor: pointer; }
.menu-trigger {
  height: 33px; padding: 0 11px; border-radius: 999px; font-size: 12.5px;
  background: rgba(13, 23, 39, 0.64);
  border: 1px solid rgba(148, 197, 255, 0.2);
  backdrop-filter: blur(18px);
  -webkit-backdrop-filter: blur(18px);
  color: var(--emphasis);
  transition: border-color var(--motion-fast), color var(--motion-fast), background var(--motion-fast);
}
.menu-trigger:hover, .menu-trigger[aria-expanded=true] {
  color: #f8fbff;
  background: rgba(20, 36, 62, 0.82);
  border-color: rgba(108, 203, 255, 0.56);
}
.menu-panel {
  position: absolute; z-index: 30; inset: calc(100% + 6px) 0 auto auto;
  width: 218px; padding: 5px; border-radius: 11px;
  border: 1px solid rgba(148, 197, 255, 0.24);
  background: rgba(13, 24, 42, 0.92);
  backdrop-filter: blur(20px);
  -webkit-backdrop-filter: blur(20px);
  box-shadow: 0 18px 40px -12px rgba(0, 0, 0, 0.82), inset 0 1px 0 rgba(210, 238, 255, 0.14);
}
.menu-panel button {
  width: 100%; min-height: 36px; padding: 0 10px; border: 0; border-radius: 7px;
  background: transparent; text-align: left; font-size: 13px;
}
.menu-panel button:enabled:is(:hover, :focus-visible) { background: rgba(108, 203, 255, 0.14); }
.menu-panel button:disabled { color: var(--muted); opacity: .65; cursor: default; }
.menu-panel kbd { margin-inline-start: auto; color: var(--muted); font-size: 11px; }
.separator { border-top: 1px solid var(--line); margin: 4px 6px; }
@media (forced-colors: active) {
  .menu-panel, .menu-trigger { border-color: ButtonText; }
  .menu-panel button:focus-visible { outline: 2px solid Highlight; }
}
</style>
