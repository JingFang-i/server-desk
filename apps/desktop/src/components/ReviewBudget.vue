<script setup lang="ts">
import { NButton, NInputNumber, NSwitch } from "naive-ui";
import { reviewDefaults } from "../api/review";
import SettingHelp from "./SettingHelp.vue";

const timeoutMs = defineModel<number>("timeoutMs", { required: true });
const maxTokens = defineModel<number>("maxTokens", { required: true });
const retryTruncated = defineModel<boolean>("retryTruncated", { required: true });

function applyRecommended() {
  timeoutMs.value = reviewDefaults.timeoutMs;
  maxTokens.value = reviewDefaults.maxTokens;
}
</script>

<template>
  <section class="budget" aria-label="审查预算">
    <header>
      <strong>审查预算</strong>
      <small>建议 {{ reviewDefaults.timeoutMs }} ms、{{ reviewDefaults.maxTokens }} token，保存后生效。</small>
      <n-button size="small" :disabled="timeoutMs === reviewDefaults.timeoutMs && maxTokens === reviewDefaults.maxTokens"
        @click="applyRecommended">应用建议值</n-button>
    </header>
    <div class="fields">
      <div>
        <div class="title">
          审查超时
          <SettingHelp label="审查超时">单次审查最长等待时间，含排队、初次请求和重试。超时后按失败策略处理。</SettingHelp>
        </div>
        <n-input-number :value="timeoutMs" :min="1000" :max="30000" :step="500" :precision="0"
          :input-props="{ 'aria-label': '审查超时' }" @update:value="v => { if (v !== null) timeoutMs = v; }">
          <template #suffix>ms</template>
        </n-input-number>
      </div>
      <div>
        <div class="title">
          输出 token 预算
          <SettingHelp label="输出 token 预算">首次请求的输出上限。推理模型可能在给出判定前就用完预算。</SettingHelp>
        </div>
        <n-input-number :value="maxTokens" :min="64" :max="4096" :step="64" :precision="0"
          :input-props="{ 'aria-label': '输出 token 预算' }" @update:value="v => { if (v !== null) maxTokens = v; }" />
      </div>
    </div>
    <div class="retry">
      <div>
        <div class="title">
          输出截断时重试
          <SettingHelp label="输出截断时重试">
            服务明确报告长度截断且未解析出判定时，若仍有时间和额度，按原预算的两倍重试，最低 512、最高 4096 token。预算已达上限时不再重试。
          </SettingHelp>
        </div>
        <small>最多提高预算重试一次，共用审查超时，可能增加费用。</small>
      </div>
      <n-switch v-model:value="retryTruncated" aria-label="输出截断时重试" />
    </div>
  </section>
</template>

<style scoped>
.budget { container-type: inline-size; color: var(--emphasis); padding-block: 14px; border-block: 1px solid var(--line-soft); }
header, .title, .retry { display: flex; align-items: center; gap: 6px; }
header { flex-wrap: wrap; gap: 6px 12px; }
header .n-button { margin-inline-start: auto; }
strong { color: var(--text); }
small { font-size: 12px; color: var(--muted); }
.fields { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; margin-block: 12px; }
.fields .title { margin-bottom: 5px; }
.retry { justify-content: space-between; }
@container (max-width: 380px) {
  .fields { grid-template-columns: 1fr; }
}
</style>
