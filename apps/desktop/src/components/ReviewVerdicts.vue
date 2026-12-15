<script setup lang="ts">
import { computed } from "vue";
import { NTag } from "naive-ui";
import { reviewVerdict } from "../api/review";

const props = defineProps<{ result: { staticVerdict: string; aiVerdict: string; finalVerdict: string } }>();
const stages = computed(() => [
  ["静态", props.result.staticVerdict], ["AI", props.result.aiVerdict], ["最终", props.result.finalVerdict],
].map(([stage, code]) => ({ stage, ...reviewVerdict(code) })));
</script>

<template>
  <div class="verdicts">
    <n-tag v-for="item in stages" :key="item.stage" size="small" :type="item.type" :bordered="false">
      {{ item.stage }} {{ item.label }}
    </n-tag>
  </div>
</template>

<style scoped>
.verdicts { display: flex; flex-wrap: wrap; gap: 6px; }
</style>
