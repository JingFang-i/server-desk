<script setup lang="ts">
import { ref, useId } from "vue";
import { HelpCircleOutline } from "@vicons/ionicons5";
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
      >
        <HelpCircleOutline aria-hidden="true" width="17" height="17" />
      </button>
    </template>
    <div :id="id" class="help-copy"><slot /></div>
  </n-popover>
</template>

<style scoped>
.setting-help {
  display: inline-grid;
  place-items: center;
  flex: none;
  width: 24px;
  height: 24px;
  padding: 0;
  border: 0;
  border-radius: 50%;
  background: transparent;
  color: var(--muted);
  cursor: pointer;
}
.setting-help:hover, .setting-help[aria-expanded="true"] { color: var(--accent); }
.setting-help:focus-visible { outline: 2px solid var(--accent); }
.help-copy { max-width: min(320px, calc(100vw - 56px)); line-height: 1.65; font-size: 13px; overflow-wrap: anywhere; }
</style>
