<script setup lang="ts">
import { computed } from "vue";
import { NButton } from "naive-ui";
import { maxReviewTimeoutMs } from "../api/review";

const timeoutMs = defineModel<number>({ required: true });
const next = computed(() => timeoutMs.value < 30_000 ? 30_000 : maxReviewTimeoutMs);
</script>

<template>
  <n-button v-if="timeoutMs < next" text type="primary" size="small"
    title="只调整草稿中的审查超时，验证并保存后生效" @click="timeoutMs = next">
    延长至 {{ next / 1000 }} 秒
  </n-button>
  <small v-else>已达 {{ maxReviewTimeoutMs / 1000 }} 秒上限</small>
</template>
