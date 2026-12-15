<script setup lang="ts">
defineProps<{ reason: string }>();
</script>

<template>
  <p class="approval-reason">
    <strong>审批原因</strong>
    <span>{{ reason }}</span>
  </p>
</template>

<style scoped>
.approval-reason {
  display: flex;
  align-items: baseline;
  gap: 8px;
  margin: 0;
  font-size: 13px;
  line-height: 1.6;
  color: var(--emphasis);
  overflow-wrap: anywhere;
  user-select: text;
  -webkit-user-select: text;
}
strong { flex: none; color: var(--warning); font-weight: 600; }
</style>
