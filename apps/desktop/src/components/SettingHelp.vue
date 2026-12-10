<script setup lang="ts">
import { ref, useId } from "vue";
import { NPopover } from "naive-ui";

defineProps<{ label: string }>();
const open = ref(false);
const id = useId();
</script>

<template>
  <n-popover v-model:show="open" trigger="click" placement="top-start">
    <template #trigger>
      <button
        type="button"
        class="setting-help"
        :aria-label="label + '说明'"
        :aria-expanded="open"
        :aria-controls="open ? id : undefined"
        @keydown.esc.stop="open = false"
      >?</button>
    </template>
    <div :id="id" class="help-copy"><slot /></div>
  </n-popover>
</template>

<style scoped>
.setting-help {
  display: inline-grid;
  place-items: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border: 0;
  border-radius: 50%;
  background: transparent;
  color: var(--muted);
  cursor: pointer;
  font: 600 11px/1 system-ui, sans-serif;
}
.setting-help::before {
  content: "";
  position: absolute;
  width: 15px;
  height: 15px;
  border: 1px solid currentColor;
  border-radius: 50%;
}
.setting-help:hover, .setting-help[aria-expanded="true"] { color: var(--accent); }
.setting-help:focus-visible { outline: 2px solid var(--accent); }
.help-copy { max-width: min(320px, calc(100vw - 56px)); line-height: 1.65; font-size: 13px; overflow-wrap: anywhere; }
</style>
