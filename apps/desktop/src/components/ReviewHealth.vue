<script setup lang="ts">
import { computed, ref, shallowRef, watch } from "vue";
import { NButton, NCheckbox, NIcon } from "naive-ui";
import { RefreshOutline } from "@vicons/ionicons5";
import { api, type ReviewEntry, type ReviewInfo } from "../api";
import { reviewAttempts, reviewIssue, reviewMetrics, reviewTimeoutHint } from "../api/review";
import SettingHelp from "./SettingHelp.vue";
import ReviewVerdicts from "./ReviewVerdicts.vue";

const props = defineProps<{ info: ReviewInfo }>();
const records = shallowRef<ReviewEntry[]>([]);
const metrics = computed(() => reviewMetrics(records.value));
const latestFailure = computed(() => metrics.value.failures[0]);
const timeoutHint = computed(() => reviewTimeoutHint(latestFailure.value?.error ?? ""));
const expanded = ref(false);
const failuresOnly = ref(false);
const visibleRecords = computed(() => failuresOnly.value ? metrics.value.failures : records.value);
const loading = ref(false);
const historyFailed = ref(false);
const snapshot = shallowRef<ReviewInfo | null>(props.info);
const approvalStats = computed(() => snapshot.value ? snapshot.value.approvalStats : null);
const showAllReasons = ref(false);
const REASON_PREVIEW = 4;
const remaining = ref(0);
let version = 0;

// 刷新只更新健康快照，不能覆盖配置草稿或使已验证的草稿失效。
async function refresh(saved?: ReviewInfo) {
  const current = ++version;
  loading.value = true;
  try {
    // 审批请求按实际入队统计。即使没有模型记录或读取记录失败，仍可查看审批原因。
    const [info, entries] = await Promise.allSettled([saved ?? api.aiReviewInfo(), api.aiReviewRecent(100)]);
    if (current !== version) return;
    snapshot.value = info.status === "fulfilled" ? info.value : null;
    if (entries.status === "fulfilled") records.value = entries.value;
    historyFailed.value = entries.status === "rejected";
  } finally {
    if (current === version) loading.value = false;
  }
}

watch(() => props.info, info => void refresh(info), { immediate: true });
watch(snapshot, (info, _, onCleanup) => {
  remaining.value = info?.breakerRemainingSecs ?? 0;
  if (!remaining.value) return;
  const until = Date.now() + remaining.value * 1000;
  const timer = window.setInterval(() => {
    remaining.value = Math.max(0, Math.ceil((until - Date.now()) / 1000));
    if (!remaining.value) window.clearInterval(timer);
  }, 1000);
  onCleanup(() => window.clearInterval(timer));
}, { immediate: true });

function localTime(ts: string) {
  return new Date(ts).toLocaleString("zh-CN", { hour12: false });
}
</script>

<template>
  <section class="health" aria-label="审查健康" :aria-busy="loading">
    <header>
      <strong>审查健康</strong>
      <SettingHelp label="审查健康">
        汇总最近 100 条正式审查记录，包含历史配置。成功率和平均耗时仅统计调用过模型的审查，每次审查含重试只算一次。
        获得有效判定即算成功，包括建议审批和建议拒绝。调试不参与统计。
      </SettingHelp>
      <span v-if="!loading" class="state">
        <template v-if="!snapshot">服务状态读取失败</template>
        <template v-else-if="snapshot.loadError">配置异常</template>
        <template v-else-if="!snapshot.enabled">已关闭</template>
        <template v-else-if="snapshot.keyUnreadable">密钥不可读</template>
        <template v-else-if="remaining">已熔断 · 剩余 {{ remaining }} 秒</template>
        <template v-else-if="snapshot.serviceFailures >= 3">等待探测</template>
        <template v-else-if="snapshot.serviceFailures">连续服务故障 {{ snapshot.serviceFailures }} / 3</template>
        <template v-else><span class="neutral">未熔断</span></template>
      </span>
      <n-button size="tiny" secondary :loading="loading" aria-label="刷新审查健康" @click="refresh()">
        <template #icon><n-icon :component="RefreshOutline" /></template>
        刷新
      </n-button>
    </header>
    <p v-if="historyFailed" role="alert">审查记录读取失败，请刷新重试。</p>
    <p v-else-if="!records.length">{{ loading ? "正在读取审查记录…" : "暂无正式审查记录" }}</p>
    <template v-else>
      <dl>
        <div>
          <dt>模型审查成功率</dt>
          <dd>{{ metrics.successRate === null ? "—" : metrics.successRate + "%" }}
            <small v-if="metrics.count">{{ metrics.successes }} / {{ metrics.count }}</small>
          </dd>
        </div>
        <div>
          <dt>平均耗时</dt>
          <dd>{{ metrics.averageMs ?? "—" }} <small v-if="metrics.count">ms</small></dd>
        </div>
        <div><dt>缓存命中</dt><dd>{{ metrics.cached }}</dd></div>
        <div><dt>本地跳过</dt><dd>{{ metrics.skipped }}</dd></div>
      </dl>
      <div v-if="latestFailure" class="failure">
        <div class="line">
          <strong>最近降级 · {{ reviewIssue(latestFailure.error) || "原因未知" }}</strong>
          <code>{{ latestFailure.error }}</code>
          <time :datetime="latestFailure.ts">{{ localTime(latestFailure.ts) }}</time>
        </div>
        <p v-if="latestFailure.reason">{{ latestFailure.reason }}</p>
        <span v-if="timeoutHint">{{ timeoutHint }}</span>
      </div>
      <details @toggle="expanded = ($event.currentTarget as HTMLDetailsElement).open">
        <summary>最近审查记录 · {{ records.length }} 条</summary>
        <template v-if="expanded">
          <n-checkbox v-model:checked="failuresOnly" size="small">仅看降级（{{ metrics.failures.length }}）</n-checkbox>
          <div class="records" tabindex="0" aria-label="审查记录列表">
            <p v-if="!visibleRecords.length">暂无降级记录</p>
            <article v-for="entry in visibleRecords" :key="entry.id">
              <div class="line">
                <time :datetime="entry.ts">{{ localTime(entry.ts) }}</time>
                <code>{{ entry.tool }}</code>
                <span v-if="entry.serverName">{{ entry.serverName }}</span>
                <span v-if="entry.model">{{ entry.model }}</span>
                <span>{{ entry.latencyMs }} ms{{ entry.cached ? "（缓存）" : "" }}</span>
              </div>
              <ReviewVerdicts :result="entry" />
              <code v-if="entry.commandDigest">{{ entry.commandDigest }}</code>
              <div v-if="entry.error" class="line">
                <strong>{{ reviewIssue(entry.error) || "审查状态" }}</strong>
                <code>{{ entry.error }}</code>
              </div>
              <p v-if="entry.reason">{{ entry.reason }}</p>
              <div v-if="entry.attempts || entry.tokensIn || entry.tokensOut" class="line">
                <span v-if="entry.attempts">{{ reviewAttempts(entry) }}</span>
                <span v-if="entry.tokensIn || entry.tokensOut">输入 {{ entry.tokensIn }} · 输出 {{ entry.tokensOut }} token</span>
              </div>
            </article>
          </div>
        </template>
      </details>
    </template>
    <section v-if="approvalStats !== undefined" class="approval-stats" aria-label="人工审批原因">
      <header>
        <strong>人工审批原因</strong>
        <SettingHelp label="人工审批原因">
          最近 100 次实际发起的审批请求，每次只统计一个触发原因，包含文件操作和未送审请求。
          本地规则先触发审批时，后续 AI 意见不会改变统计。
        </SettingHelp>
        <span v-if="approvalStats?.total">最近 {{ approvalStats.total }} 次</span>
        <n-button v-if="approvalStats && approvalStats.reasons.length > REASON_PREVIEW"
          text size="tiny" :aria-expanded="showAllReasons" @click="showAllReasons = !showAllReasons">
          {{ showAllReasons ? "收起" : `查看全部 ${approvalStats.reasons.length} 类` }}
        </n-button>
      </header>
      <p v-if="!approvalStats">暂时无法读取审批原因，请刷新重试。</p>
      <p v-else-if="!approvalStats.total">暂无人工审批请求</p>
      <ul v-else>
        <li v-for="reason in approvalStats.reasons.slice(0, showAllReasons ? undefined : REASON_PREVIEW)" :key="reason.label">
          <span>{{ reason.label }}</span>
          <div class="track" aria-hidden="true"><i :style="{ width: reason.count / approvalStats.total * 100 + '%' }" /></div>
          <span>{{ reason.count }} 次</span>
        </li>
      </ul>
    </section>
  </section>
</template>

<style scoped>
.health {
  container-type: inline-size;
  padding: 12px 14px;
  margin-block: 2px 8px;
  border-radius: var(--radius-control);
  background: var(--field);
  font-size: 12px;
  color: var(--muted);
  overflow-wrap: anywhere;
  font-variant-numeric: tabular-nums;
}
header, .line { display: flex; align-items: center; flex-wrap: wrap; gap: 4px 10px; }
header strong { font-size: 14px; color: var(--text); margin-inline-end: -6px; }
header .n-button { margin-inline-start: auto; }
.state, .failure strong { color: var(--warning); }
.neutral, p, article strong { color: var(--emphasis); }
dl { display: grid; grid-template-columns: 1.4fr 1.1fr 1fr 1fr; gap: 10px; margin: 14px 0; }
dd { font-size: 19px; font-weight: 600; color: var(--text); margin: 0; }
small { font-size: 12px; color: var(--muted); font-weight: 400; }
p { margin: 0; user-select: text; -webkit-user-select: text; }
header + p { margin-top: 8px; }
p[role=alert] { color: var(--danger); }
.failure, article { display: grid; gap: 6px; border-top: 1px solid var(--line); padding-block: 10px; }
summary { border-top: 1px solid var(--line); padding-top: 10px; cursor: pointer; color: var(--accent); }
details[open] summary { margin-bottom: 8px; }
.records { max-height: min(420px, 50vh); overflow: auto; margin-top: 8px; }
article > code { white-space: pre-wrap; color: var(--text); }
.approval-stats { border-top: 1px solid var(--line); margin-top: 12px; padding-top: 10px; }
.approval-stats ul { margin: 8px 0 0; padding: 0; display: grid; gap: 6px; color: var(--emphasis); }
.approval-stats li {
  display: grid;
  align-items: center;
  grid-template-columns: minmax(0, .8fr) minmax(0, 1fr) 4em;
  gap: 8px;
}
.approval-stats li > span:last-child { text-align: right; font-weight: 600; }
.track, .track i { display: block; height: 5px; border-radius: 4px; background: var(--line); }
.track i { background: var(--accent); }
@container (max-width: 460px) {
  dl { grid-template-columns: 1fr 1fr; }
  .approval-stats li { grid-template-columns: minmax(0, 1.6fr) minmax(0, 1fr) 3.5em; }
}
</style>
