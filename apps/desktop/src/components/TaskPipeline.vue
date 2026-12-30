<script setup lang="ts">
import { computed, ref } from "vue";
import { NIcon, NTag } from "naive-ui";
import {
  CheckmarkCircleOutline,
  CloseCircleOutline,
  EllipseOutline,
  RemoveCircleOutline,
  SyncOutline,
  WarningOutline,
  ArrowForwardOutline,
} from "@vicons/ionicons5";
import type { AuditEntry, ReviewEntry } from "../api";
import { reviewAttempts, reviewIssue, reviewTimeoutHint, reviewVerdict } from "../api/review";
import {
  buildReviewSnapshot,
  buildTaskPipeline,
  categoryLabel,
  policyLabel,
  riskMeta,
  thresholdLabel,
  type PipelineNode,
  type PipelineStatus,
} from "../api/taskPipeline";
import type { ActivityItem, TaskStageEvent } from "../stores/activity";

const props = defineProps<{
  task?: ActivityItem;
  liveStages: TaskStageEvent[];
  auditRecords: AuditEntry[];
  reviewRecords: ReviewEntry[];
}>();

const activeStage = ref<string>("");

const nodes = computed(() =>
  buildTaskPipeline({
    task: props.task,
    liveStages: props.liveStages,
    auditRecords: props.auditRecords,
    reviewRecords: props.reviewRecords,
  }),
);

const reviewSnap = computed(() =>
  buildReviewSnapshot(props.liveStages, props.reviewRecords),
);

const timeoutHint = computed(() => reviewTimeoutHint(reviewSnap.value?.errorCode ?? ""));

const filteredStages = computed(() =>
  activeStage.value
    ? props.liveStages.filter(ev => ev.stage === activeStage.value)
    : props.liveStages,
);

function statusIcon(status: PipelineStatus) {
  switch (status) {
    case "running": return SyncOutline;
    case "passed": return CheckmarkCircleOutline;
    case "warn": return WarningOutline;
    case "blocked":
    case "failed": return CloseCircleOutline;
    case "skipped": return RemoveCircleOutline;
    default: return EllipseOutline;
  }
}

function tagType(status: PipelineStatus) {
  switch (status) {
    case "running": return "info";
    case "passed": return "success";
    case "warn": return "warning";
    case "blocked":
    case "failed": return "error";
    default: return "default";
  }
}

function lineClass(from: PipelineNode, to: PipelineNode) {
  if (from.status === "blocked" || from.status === "failed") return "line-stop";
  if (to.status === "skipped") return "line-skip";
  if (to.status === "pending") return "line-pending";
  if (to.status === "running") return "line-active";
  return "line-done";
}

function toggleStage(id: string) {
  activeStage.value = activeStage.value === id ? "" : id;
}

function clock(ts?: string) {
  if (!ts) return "";
  return new Date(ts).toLocaleTimeString("zh-CN", { hour12: false });
}
</script>

<template>
  <section class="pipeline-wrap" aria-label="任务执行流水线">
    <div class="flow-strip" role="list">
      <template v-for="(node, idx) in nodes" :key="node.id">
        <button
          type="button"
          class="flow-node"
          role="listitem"
          :class="[`is-${node.status}`, { 'is-selected': activeStage === node.id }]"
          :aria-pressed="activeStage === node.id"
          @click="toggleStage(node.id)"
        >
          <span class="node-icon">
            <n-icon :component="statusIcon(node.status)" size="16" :class="{ spin: node.status === 'running' }" />
          </span>
          <span class="node-label">{{ node.label }}</span>
          <span class="node-badge">{{ node.badge }}</span>
          <div v-if="node.progress" class="node-progress" :aria-label="`已完成 ${node.progress.completed} / ${node.progress.total}`">
            <i :style="{ width: `${Math.round(node.progress.completed / node.progress.total * 100)}%` }" />
          </div>
          <small v-if="node.progress" class="node-progress-text">
            {{ node.progress.completed }} / {{ node.progress.total }} 台
          </small>
        </button>
        <span
          v-if="idx < nodes.length - 1"
          class="flow-connector"
          :class="lineClass(node, nodes[idx + 1])"
          aria-hidden="true"
        />
      </template>
    </div>

    <div v-if="activeStage" class="stage-focus">
      <template v-for="node in nodes.filter(n => n.id === activeStage)" :key="node.id">
        <div class="focus-head">
          <strong>{{ node.label }}</strong>
          <n-tag size="tiny" :type="tagType(node.status)" :bordered="false">{{ node.badge }}</n-tag>
          <time v-if="node.ts">{{ clock(node.ts) }}</time>
          <button type="button" class="clear-btn" @click="activeStage = ''">显示全部阶段</button>
        </div>
        <p v-if="node.summary">{{ node.summary }}</p>
      </template>
    </div>

    <section v-if="reviewSnap" class="review-xray" :class="`xray-${reviewSnap.status}`" aria-label="AI 审查过程">
      <header class="xray-head">
        <strong>AI 审查过程</strong>
        <n-tag v-if="reviewSnap.live" size="tiny" type="info" :bordered="false">审查中</n-tag>
        <n-tag v-if="reviewSnap.cached" size="tiny" type="default" :bordered="false">缓存命中</n-tag>
        <n-tag v-if="thresholdLabel(reviewSnap.threshold)" size="tiny" :bordered="false">
          {{ thresholdLabel(reviewSnap.threshold) }}
        </n-tag>
        <n-tag v-if="policyLabel(reviewSnap.policyMode)" size="tiny" type="success" :bordered="false">
          {{ policyLabel(reviewSnap.policyMode) }}
        </n-tag>
      </header>

      <div class="verdict-flow" aria-label="判定流向">
        <div class="vf-step">
          <small>静态判定</small>
          <n-tag size="small" :type="reviewVerdict(reviewSnap.staticVerdict).type" :bordered="false">
            {{ reviewVerdict(reviewSnap.staticVerdict).label }}
          </n-tag>
        </div>
        <n-icon :component="ArrowForwardOutline" size="14" class="vf-arrow" aria-hidden="true" />
        <div class="vf-step">
          <small>AI 判定</small>
          <div class="vf-tags">
            <n-tag v-if="reviewSnap.live" size="small" type="info" :bordered="false">推理中…</n-tag>
            <n-tag v-else size="small" :type="reviewVerdict(reviewSnap.aiVerdict).type" :bordered="false">
              {{ reviewVerdict(reviewSnap.aiVerdict).label }}
            </n-tag>
            <n-tag v-if="reviewSnap.risk" size="small" :type="riskMeta(reviewSnap.risk).type" :bordered="false">
              {{ riskMeta(reviewSnap.risk).label }}
            </n-tag>
          </div>
        </div>
        <n-icon :component="ArrowForwardOutline" size="14" class="vf-arrow" aria-hidden="true" />
        <div class="vf-step">
          <small>最终决策</small>
          <n-tag v-if="reviewSnap.finalVerdict" size="small" :type="reviewVerdict(reviewSnap.finalVerdict).type" :bordered="false">
            {{ reviewVerdict(reviewSnap.finalVerdict).label }}
          </n-tag>
          <n-tag v-else size="small" type="default" :bordered="false">等待中</n-tag>
        </div>
      </div>

      <p v-if="reviewSnap.reason" class="xray-reason">{{ reviewSnap.reason }}</p>
      <p v-if="reviewSnap.errorCode" class="xray-error">
        <strong>{{ reviewIssue(reviewSnap.errorCode) || "审查异常" }}</strong>
        <code>{{ reviewSnap.errorCode }}</code>
        <span v-if="timeoutHint"> · {{ timeoutHint }}</span>
      </p>

      <div v-if="reviewSnap.categories.length" class="xray-cats">
        <span class="cat-label">风险类别</span>
        <n-tag v-for="cat in reviewSnap.categories" :key="cat" size="tiny" :bordered="false">
          {{ categoryLabel(cat) }}
        </n-tag>
      </div>

      <code v-if="reviewSnap.commandDigest" class="xray-cmd">{{ reviewSnap.commandDigest }}</code>

      <dl class="xray-metrics">
        <div v-if="reviewSnap.model">
          <dt>模型</dt>
          <dd>{{ reviewSnap.model }}</dd>
        </div>
        <div v-if="reviewSnap.latencyMs !== null">
          <dt>耗时</dt>
          <dd>{{ reviewSnap.latencyMs }} ms</dd>
        </div>
        <div v-if="reviewSnap.attempts">
          <dt>调用</dt>
          <dd>{{ reviewAttempts(reviewSnap) }}</dd>
        </div>
        <div v-if="reviewSnap.tokensIn || reviewSnap.tokensOut">
          <dt>Token</dt>
          <dd>{{ reviewSnap.tokensIn }} / {{ reviewSnap.tokensOut }}</dd>
        </div>
      </dl>
    </section>

    <details v-if="filteredStages.length" class="live-trace" :open="!!task?.running || !!activeStage">
      <summary>实时阶段轨迹（{{ filteredStages.length }} 条）</summary>
      <ul>
        <li v-for="(ev, idx) in filteredStages" :key="`${ev.ts}-${ev.stage}-${idx}`" :class="`trace-${ev.status}`">
          <time>{{ clock(ev.ts) }}</time>
          <span class="trace-title">{{ ev.title }}</span>
          <span class="trace-summary">{{ ev.summary }}</span>
        </li>
      </ul>
    </details>
  </section>
</template>

<style scoped>
.pipeline-wrap { display: grid; gap: 12px; margin: 14px 0 4px; }
.flow-strip {
  display: flex;
  align-items: stretch;
  gap: 0;
  padding: 12px;
  border-radius: var(--radius-panel);
  background: linear-gradient(155deg, rgba(13, 23, 42, 0.78), rgba(8, 15, 29, 0.86));
  border: 1px solid var(--line);
  box-shadow: inset 0 1px 0 rgba(186, 224, 255, 0.10);
  overflow-x: auto;
}
.flow-node {
  flex: 1 0 88px;
  display: grid;
  justify-items: center;
  gap: 4px;
  padding: 8px 6px;
  border-radius: var(--radius-control);
  border: 1px solid transparent;
  background: transparent;
  color: var(--muted);
  cursor: pointer;
  font: inherit;
  text-align: center;
  transition: background 0.16s ease, border-color 0.16s ease;
}
.flow-node:hover { background: var(--surface-raised); color: var(--text); }
.flow-node.is-selected { border-color: var(--accent); background: var(--accent-soft); }
.node-icon {
  width: 28px;
  height: 28px;
  border-radius: 50%;
  display: grid;
  place-items: center;
  background: var(--surface);
  border: 1px solid var(--line);
}
.node-label { font-size: 12px; color: var(--emphasis); font-weight: 500; }
.node-badge { font-size: 11px; color: var(--muted); line-height: 1.2; }
.is-passed .node-icon { color: var(--success); border-color: color-mix(in srgb, var(--success) 45%, transparent); }
.is-passed .node-badge { color: var(--success); }
.is-running .node-icon {
  color: var(--accent);
  border-color: var(--accent);
  box-shadow: 0 0 16px -2px var(--glow-accent), 0 0 0 3px var(--accent-soft);
}
.is-running .node-badge { color: var(--accent); }
.is-warn .node-icon { color: var(--warning); border-color: color-mix(in srgb, var(--warning) 45%, transparent); }
.is-warn .node-badge { color: var(--warning); }
.is-blocked .node-icon, .is-failed .node-icon { color: var(--danger); border-color: color-mix(in srgb, var(--danger) 45%, transparent); }
.is-blocked .node-badge, .is-failed .node-badge { color: var(--danger); }
.is-skipped .node-icon { color: var(--muted); border-style: dashed; }
.flow-connector {
  flex: 0 0 18px;
  align-self: flex-start;
  margin-top: 21px;
  height: 2px;
  background: var(--line);
}
.line-done { background: var(--success); box-shadow: 0 0 8px var(--glow-success); }
.line-active { background: var(--accent); box-shadow: 0 0 10px var(--glow-accent); }
.line-skip { background: none; border-top: 2px dashed var(--muted); opacity: 0.55; }
.line-stop { background: var(--danger); opacity: 0.6; }
.node-progress { width: 100%; height: 4px; border-radius: 4px; background: var(--line); overflow: hidden; margin-top: 2px; }
.node-progress i { display: block; height: 100%; background: var(--accent); transition: width 0.2s ease; }
.node-progress-text { font: 11px/1.2 var(--mono); color: var(--accent); }

.stage-focus {
  padding: 10px 12px;
  border-radius: var(--radius-control);
  background: var(--surface-raised);
  border: 1px solid var(--line);
  font-size: 12px;
}
.focus-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.focus-head time { font-family: var(--mono); color: var(--muted); font-size: 11px; }
.clear-btn { margin-left: auto; background: none; border: none; color: var(--accent); cursor: pointer; font: inherit; font-size: 12px; }
.stage-focus p { margin: 6px 0 0; color: var(--emphasis); }

.review-xray {
  display: grid;
  gap: 10px;
  padding: 14px;
  border-radius: var(--radius-panel);
  background: linear-gradient(155deg, rgba(14, 24, 44, 0.84), rgba(8, 15, 29, 0.9));
  border: 1px solid var(--line);
  box-shadow: 0 16px 32px -20px rgba(0, 0, 0, 0.78), inset 0 1px 0 rgba(186, 224, 255, 0.14);
}
.xray-running { border-color: color-mix(in srgb, var(--accent) 55%, var(--line)); }
.xray-passed { border-color: color-mix(in srgb, var(--success) 40%, var(--line)); }
.xray-warn { border-color: color-mix(in srgb, var(--warning) 45%, var(--line)); }
.xray-blocked, .xray-failed { border-color: color-mix(in srgb, var(--danger) 45%, var(--line)); }
.xray-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.xray-head strong { font-size: 13px; color: var(--text); }
.verdict-flow {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  padding: 10px 12px;
  border-radius: var(--radius-control);
  background: var(--surface);
  border: 1px solid var(--line-soft);
}
.vf-step { display: grid; gap: 4px; }
.vf-step small { font-size: 11px; color: var(--muted); }
.vf-tags { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.vf-arrow { color: var(--muted); }
.xray-reason { margin: 0; font-size: 13px; color: var(--emphasis); user-select: text; -webkit-user-select: text; }
.xray-error { margin: 0; font-size: 12px; color: var(--warning); display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
.xray-error code { font: 11px/1.4 var(--mono); color: var(--muted); }
.xray-cats { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; font-size: 12px; color: var(--muted); }
.xray-cmd {
  display: block;
  padding: 8px 10px;
  border-radius: 6px;
  background: var(--surface);
  font: 12px/1.5 var(--mono);
  color: var(--emphasis);
  white-space: pre-wrap;
  word-break: break-all;
}
.xray-metrics {
  display: flex;
  flex-wrap: wrap;
  gap: 10px 18px;
  margin: 0;
  padding-top: 8px;
  border-top: 1px solid var(--line-soft);
  font-size: 12px;
}
.xray-metrics dt { font-size: 11px; color: var(--muted); }
.xray-metrics dd { margin: 2px 0 0; font-family: var(--mono); color: var(--text); }

.live-trace {
  padding: 10px 12px;
  border-radius: var(--radius-control);
  background: var(--field);
  border: 1px solid var(--line-soft);
  font-size: 12px;
}
.live-trace summary { cursor: pointer; color: var(--accent); font-weight: 500; }
.live-trace ul { list-style: none; margin: 10px 0 0; padding: 0; display: grid; gap: 6px; }
.live-trace li { display: grid; grid-template-columns: 62px auto minmax(0, 1fr); gap: 8px; align-items: baseline; }
.live-trace time { font-family: var(--mono); color: var(--muted); font-size: 11px; }
.trace-title { color: var(--emphasis); font-weight: 500; white-space: nowrap; }
.trace-summary { color: var(--muted); overflow-wrap: anywhere; }
.trace-passed .trace-title { color: var(--success); }
.trace-running .trace-title { color: var(--accent); }
.trace-warn .trace-title { color: var(--warning); }
.trace-blocked .trace-title, .trace-failed .trace-title { color: var(--danger); }

.spin { animation: sd-spin 1.1s linear infinite; }
@keyframes sd-spin { from { transform: rotate(0deg); } to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) {
  .spin { animation: none; }
  .flow-node, .node-progress i { transition: none; }
}
</style>
