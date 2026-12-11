<script setup lang="ts">
import { ref, watch } from "vue";
import { NButton, NInput, NInputNumber, NModal, NRadioButton, NRadioGroup, NTag } from "naive-ui";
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
const prompt = defineModel<string>("prompt", { required: true });
const emit = defineEmits<{ validated: [passed: boolean] }>();
const mode = ref<"command" | "validation">("command");
const command = ref("df -h /");
const running = ref(false);
const result = ref<ReviewTestResult | null>(null);
const error = ref("");
let revision = 0;
const labels: Record<string, string> = {
  allow: "放行", review: "建议审批", deny: "建议拒绝", approval: "需审批",
  blocked: "拦截", error: "降级", skipped: "未送审",
};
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
            <n-button size="tiny" quaternary @click="command = 'touch /tmp/review-sample'">文件写入</n-button>
          </div>
        </div>
        <n-input id="review-debug-command" v-model:value="command" type="textarea" :rows="3"
          :input-props="{ 'aria-label': '样本命令' }" placeholder="输入要模拟审查的命令" />
        <p class="hint">可送审的样本会发给上方模型。仅模拟单机命令判定，不连接服务器或执行命令。</p>
      </template>
      <p v-else class="hint">用固定只读样本 <code>uptime</code> 验证当前草稿。模型返回完整的放行判定后，可在设置页保存启用。</p>
      <details class="parameters">
        <summary>调整草稿参数</summary>
        <div class="fields">
          <label>超时（ms）
            <n-input-number :value="timeoutMs" :min="1000" :max="30000" :step="500" @update:value="v => { if (v !== null) timeoutMs = v; }" />
          </label>
          <label>输出 token 预算
            <n-input-number :value="maxTokens" :min="64" :max="4096" :step="64" @update:value="v => { if (v !== null) maxTokens = v; }" />
          </label>
        </div>
        <p class="hint">
          本地模型（Ollama / LM Studio）建议超时 20000–30000ms、输出预算 512 左右：模型不收尾时会写满预算，
          预算越大越容易先撞超时。自定义提示词若缺少 JSON 示例，小模型容易一路写下去不收尾。
        </p>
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
        <div class="stages">
          <div v-for="[label, value] in [['静态判定', result.staticVerdict], ['模型判定', result.aiVerdict], ['最终判定', result.finalVerdict]]" :key="label">
            <span>{{ label }}</span>
            <n-tag size="small" :bordered="false" :type="value === 'allow' ? 'success' : value === 'blocked' || value === 'deny' ? 'error' : 'warning'">{{ labels[value] }}</n-tag>
          </div>
        </div>
        <strong v-if="mode === 'validation'">{{ result.ok ? "配置验证通过" : "配置验证未通过" }}</strong>
        <p v-if="result.error" class="error">{{ result.error }}</p>
        <p v-if="result.reason && result.reason !== result.error">{{ result.reason }}</p>
        <small v-if="result.aiVerdict !== 'skipped'">{{ result.model || config.model }} · {{ result.latencyMs }} ms</small>
      </section>
    </div>
  </n-modal>
</template>

<style scoped>
.debug-modal { width: min(660px, calc(100vw - 32px)); max-height: calc(100vh - 48px); overflow: auto; }
.debug-body { display: grid; gap: 14px; }
.target, .sample-bar, .run-row, .stages { display: flex; gap: 10px; align-items: center; flex-wrap: wrap; }
.target span, .hint, small, .stages span { color: var(--muted); font-size: 12px; }
.target { overflow-wrap: anywhere; }
.sample-bar { justify-content: space-between; margin-bottom: -8px; }
p { margin: 0; }
.parameters, .result { border-top: 1px solid var(--line); padding-top: 12px; }
summary { cursor: pointer; }
.fields { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; margin: 12px 0; }
.parameters label, .result { display: grid; gap: 6px; }
.parameters p { margin-top: 6px; }
.stages { gap: 24px; margin-bottom: 6px; }
.stages > div { display: grid; justify-items: start; gap: 4px; }
.error { color: var(--danger); overflow-wrap: anywhere; }
</style>
