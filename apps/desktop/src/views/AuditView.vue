<script setup lang="ts">
import { computed, h, onActivated, onDeactivated, reactive, ref } from "vue";
import {
  NAlert,
  NButton,
  NCard,
  NDataTable,
  NDatePicker,
  NInput,
  NDrawer,
  NDrawerContent,
  NEmpty,
  NIcon,
  NSelect,
  NTag,
  useMessage,
  type DataTableColumns,
} from "naive-ui";
import { CopyOutline, DocumentTextOutline, RefreshOutline } from "@vicons/ionicons5";
import SettingHelp from "../components/SettingHelp.vue";
import { api, type AuditEntry, type HistoryScope } from "../api";
import HistoryCleanup from "../components/HistoryCleanup.vue";
import { useServersStore } from "../stores/servers";
import { auditDates } from "../api/auditDates";
import { reviewOutcome } from "../api/review";
import { callOutcome } from "../api/callOutcome";

const emit = defineEmits<{ task: [id: string] }>();
const message = useMessage();
const rows = ref<AuditEntry[]>([]);
const loading = ref(false);
const loadError = ref(false);
let refreshVersion = 0;
const expanded = ref(false);
const dateRange = ref<[number, number] | null>(null);
const serverFilter = ref<string | null>(null);
const requestFilter = ref("");
const assets = useServersStore();
const serverOptions = computed(() => assets.servers.map(({ id, name }) => ({ label: name, value: id })));
function toggleFilters() {
  expanded.value = !expanded.value;
  if (expanded.value && !assets.servers.length) void assets.load();
}
const sourceFilter = ref<string>("all");

const sourceOptions = [
  { label: "全部来源", value: "all" },
  { label: "AI（MCP）", value: "ai" },
  { label: "用户手动", value: "manual" },
  { label: "用户（界面操作）", value: "user" },
];

/** 动作筛选（R8.4）：SQL 层 action = ?，覆盖高频排查场景 */
const actionFilter = ref<string>("all");
const actionOptions = [
  { label: "全部动作", value: "all" },
  { label: "清理记录", value: "history_cleanup" },
  { label: "修改主密码", value: "vault_change_password" },
  { label: "AI 审查", value: "ai_review" },
  { label: "AI 命令执行", value: "mcp_exec_command" },
  { label: "AI 批量执行", value: "mcp_exec_batch" },
  { label: "AI 巡检", value: "mcp_inspect_health" },
  { label: "手动巡检与值守", value: "health_check" },
  { label: "值守设置", value: "health_watch" },
  { label: "AI 研判", value: "health_diagnose" },
  { label: "分步排查", value: "investigate" },
  { label: "采集排查证据", value: "evidence" },
  { label: "核查应用服务", value: "service_check" },
  { label: "事件复盘与确认", value: "incident_update" },
  { label: "应用拓扑设置", value: "topology_update" },
  { label: "增强值守设置", value: "duty_update" },
  { label: "服务修复预演", value: "recovery_plan" },
  { label: "服务启动", value: "recovery_apply" },
  { label: "修复复核", value: "recovery_verify" },
  { label: "服务回退", value: "recovery_rollback" },
  { label: "AI 读取事件", value: "mcp_list_incidents" },
  { label: "AI 读取拓扑", value: "mcp_service_topology" },
  { label: "MCP 调用回执", value: "mcp_call_finished" },
  { label: "MCP 状态查询", value: "mcp_get_call_status" },
  { label: "AI 文件写入", value: "mcp_write_file" },
  { label: "AI 审批请求", value: "mcp_approval_requested" },
  { label: "保存长期授权", value: "command_grant_save" },
  { label: "使用长期授权", value: "command_grant_use" },
  { label: "撤销长期授权", value: "command_grant_revoke" },
  { label: "系统通知授权", value: "notify_permission" },
  { label: "通知通道测试", value: "notify_test" },
  { label: "活动悬浮窗", value: "float_window" },
  { label: "手动命令", value: "ssh_exec" },
];

const rowKey = (r: AuditEntry) => r.id;

/** 会话筛选在 SQL 层完成；分页也在 SQL 层（LIMIT/OFFSET + COUNT），前端只渲染当前页 */
const sessionFilter = ref<string>("all");
const sessionList = ref<string[]>([]);
const sessionOptions = computed(() =>
  [{ label: "全部会话", value: "all" }].concat(
    sessionList.value.map((s) => ({ label: s, value: s }))
  )
);
/** 审计落库失败次数：>0 时必须让用户看到，不能静默 */
const auditFailures = ref(0);

function fmtTs(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleString("zh-CN", { hour12: false });
}

/** 列表里只展示内容摘要（折叠空白并截断） */
const DETAIL_PREVIEW_LEN = 42;
function preview(text: string): string {
  if (!text) return "—";
  const oneLine = text.replace(/\s+/g, " ").trim();
  return oneLine.length > DETAIL_PREVIEW_LEN
    ? oneLine.slice(0, DETAIL_PREVIEW_LEN) + "…"
    : oneLine;
}

function displayOutcome(row: AuditEntry) {
  const lower = row.outcome.toLowerCase();
  if (row.action === "ai_review") {
    const result = reviewOutcome(lower);
    if (result) return result;
  }
  const call = callOutcome(lower.replace(/^ok:/, ""));
  if (call) return call;
  if (row.resultStatus === "pending") return { label: "已发起审批", type: "warning" } as const;
  if (row.resultStatus === "cancelled") return { label: "已取消", type: "default" } as const;
  const type = callOutcome(row.resultStatus)?.type ?? (row.ok
    ? "success"
    : lower.includes("block") || lower.includes("denied") || lower.includes("timed_out")
      ? "error"
      : "default");
  return { label: row.outcome, type } as const;
}

function outcomeTag(row: AuditEntry) {
  const { label, type } = displayOutcome(row);
  return h(NTag, { size: "small", type, bordered: false, title: row.outcome },
    { default: () => h("span", { class: "audit-ellipsis" }, label) });
}

// ---------- 详情弹窗 ----------
const detailModal = ref(false);
const detailEntry = ref<AuditEntry | null>(null);

let returnFocus: HTMLElement | null = null;

function openDetail(row: AuditEntry, event: MouseEvent) {
  returnFocus = event.currentTarget instanceof HTMLElement ? event.currentTarget : null;
  detailEntry.value = row;
  detailModal.value = true;
}

function closeDetail() {
  detailEntry.value = null;
  returnFocus?.focus();
  returnFocus = null;
}

async function copyDetail() {
  if (!detailEntry.value) return;
  const e = detailEntry.value;
  const serverLabel = e.serverName || e.serverId || "—";
  const serverExtra = e.serverName && e.serverId ? `（ID: ${e.serverId}）` : "";
  const text = [
    `时间: ${fmtTs(e.ts)}`,
    `来源: ${e.source}`,
    `操作: ${e.action}`,
    `服务器: ${serverLabel}${serverExtra}`,
    `结果: ${e.outcome}`,
    ...(e.requestId ? [`请求 ID: ${e.requestId}`] : []),
    `内容:\n${e.detail || "—"}`,
  ].join("\n");
  try {
    await navigator.clipboard.writeText(text);
    message.success("已复制详情");
  } catch {
    message.warning("复制失败，请手动选择文本复制");
  }
}

const columns = computed<DataTableColumns<AuditEntry>>(() => [
  { title: "时间", key: "ts", width: 106, className: "audit-time", render: (r) => fmtTs(r.ts) },
  {
    title: "来源 / 会话",
    key: "source",
    width: 100,
    render: (r) => [
      h(NTag, {
        size: "small", bordered: false,
        type: r.source === "ai" ? "warning" : r.source === "user" ? "info" : "default",
      }, { default: () => r.source }),
      r.session && h("code", { class: "audit-secondary", title: r.session }, r.session),
    ],
  },
  {
    title: "服务器",
    key: "serverName",
    width: 132,
    render: (r) => [
      h("strong", { class: "audit-ellipsis", title: r.serverName }, r.serverName || "—"),
      r.serverId && h("code", { class: "audit-secondary", title: r.serverId }, r.serverId),
    ],
  },
  {
    title: "操作 / 内容",
    key: "action",
    minWidth: 188,
    render: (r) => [
      h("code", { class: "audit-ellipsis", title: r.action }, r.action),
      h("span", { class: "audit-secondary" }, preview(r.detail)),
    ],
  },
  { title: "结果", key: "outcome", width: 184, render: outcomeTag },
  {
    title: "",
    key: "actions",
    width: 72,
    fixed: "right",
    render: (r) =>
      h(
        NButton,
        { size: "small", type: "primary", quaternary: true, onClick: (event: MouseEvent) => openDetail(r, event) },
        { default: () => "详情" }
      ),
  },
]);

/** 服务端分页：翻页/改每页条数都会重新查询 */
const pagination = reactive({
  page: 1,
  pageSize: 50,
  itemCount: 0,
  showSizePicker: true,
  pageSizes: [20, 50, 100, 200],
  onChange: (p: number) => {
    pagination.page = p;
    void refresh();
  },
  onUpdatePageSize: (ps: number) => {
    pagination.pageSize = ps;
    pagination.page = 1;
    void refresh();
  },
});

/** 筛选条件变化回到第 1 页再查 */
function onFilterChange() {
  pagination.page = 1;
  void refresh();
}

const hasFilters = computed(() => !!(serverFilter.value || requestFilter.value || dateRange.value) || [sourceFilter.value, sessionFilter.value, actionFilter.value].some(value => value !== "all"));

function clearFilters() {
  serverFilter.value = dateRange.value = null;
  requestFilter.value = "";
  sourceFilter.value = sessionFilter.value = actionFilter.value = "all";
  onFilterChange();
}

const cleanupScope = ref<HistoryScope>({ changesOnly: false });

function afterCleanup() {
  detailModal.value = false;
  detailEntry.value = null;
  rows.value = [];
  sessionList.value = [];
  pagination.itemCount = 0;
  onFilterChange();
}

async function refresh() {
  const version = ++refreshVersion;
  loading.value = true;
  loadError.value = false;
  void api.auditFailures().then(count => {
    if (version === refreshVersion) auditFailures.value = count;
  }).catch(() => {});
  try {
    const scope = {
      source: sourceFilter.value, session: sessionFilter.value, action: actionFilter.value,
      serverId: serverFilter.value ?? undefined, requestId: requestFilter.value.trim() || undefined,
      ...auditDates(dateRange.value), changesOnly: false,
    };
    const res = await api.auditPage(pagination.page, pagination.pageSize, scope.source, scope.session, scope.action, scope);
    if (version !== refreshVersion) return;
    const lastPage = Math.max(1, Math.ceil(res.total / pagination.pageSize));
    if (pagination.page > lastPage) {
      pagination.page = lastPage;
      void refresh();
      return;
    }
    cleanupScope.value = scope;
    rows.value = res.entries;
    pagination.itemCount = res.total;
    const sessions = await api.auditSessions();
    if (version !== refreshVersion) return;
    sessionList.value = sessions;
  } catch {
    if (version === refreshVersion) loadError.value = true;
  } finally {
    if (version === refreshVersion) loading.value = false;
  }
}

onActivated(() => { void refresh(); });
onDeactivated(() => {
  refreshVersion++;
  detailModal.value = false;
  returnFocus = null;
});
</script>

<template>
  <div class="page audit-page">
    <div class="toolbar audit-toolbar">
      <n-select
        v-model:value="sourceFilter"
        :options="sourceOptions"
        class="audit-filter" aria-label="按来源筛选"
        @update:value="onFilterChange"
      />
      <n-select
        v-model:value="actionFilter"
        :options="actionOptions"
        class="audit-filter" aria-label="按动作筛选"
        @update:value="onFilterChange"
      />
      <n-select
        v-model:value="sessionFilter"
        :options="sessionOptions"
        class="audit-filter" aria-label="按会话筛选"
        placeholder="按会话筛选"
        @update:value="onFilterChange"
      />
      <n-button size="small" :type="expanded ? 'primary' : 'default'" secondary @click="toggleFilters">更多筛选</n-button>
      <n-button v-if="hasFilters" size="small" quaternary @click="clearFilters">清除筛选</n-button>
      <div class="audit-summary">
        <span>{{ loadError ? "读取失败" : loading ? "正在读取…" : `共 ${pagination.itemCount} 条记录` }}</span>
        <SettingHelp label="审计记录">记录包含 AI 操作、人工命令和安全事件。点击详情查看脱敏内容。服务器名取操作发生时的名称。</SettingHelp>
      </div>
      <HistoryCleanup :scope="cleanupScope" @cleared="afterCleanup"
        :disabled="loading || loadError || !pagination.itemCount || (cleanupScope.requestId ?? '') !== requestFilter.trim()" />
      <n-button :loading="loading" @click="refresh">
        <template #icon><n-icon :component="RefreshOutline" /></template>
        刷新
      </n-button>
    </div>
    <div v-if="expanded" class="toolbar audit-toolbar">
      <n-select v-model:value="serverFilter" clearable filterable :options="serverOptions" class="audit-filter"
        placeholder="全部服务器" aria-label="按服务器筛选" @update:value="onFilterChange" />
      <n-date-picker v-model:value="dateRange" type="daterange" clearable style="max-width:280px" @update:value="onFilterChange" />
      <n-input v-model:value="requestFilter" style="flex:1;min-width:130px" clearable placeholder="请求 ID"
        :input-props="{ 'aria-label': '按请求编号筛选' }" @keyup.enter="onFilterChange" @clear="requestFilter = ''; onFilterChange()" />
      <n-button type="primary" secondary @click="onFilterChange">查询</n-button>
    </div>
    <n-card size="small" class="audit-panel" content-style="display: flex; flex-direction: column">
      <n-alert v-if="loadError" type="error" title="暂时无法加载审计记录" class="audit-error">请点击刷新重试。</n-alert>
      <n-alert
        v-if="auditFailures > 0"
        type="error"
        :bordered="false"
        class="audit-error"
        title="审计写入失败"
      >
        有 {{ auditFailures }} 条操作未能写入审计表（数据库异常或磁盘问题）。这些操作本身可能已经执行，
        请检查数据目录权限与剩余空间。
      </n-alert>
      <n-data-table
        class="audit-table"
        remote
        :columns="columns"
        :data="rows"
        :loading="loading"
        :bordered="false"
        size="small"
        :row-key="rowKey"
        flex-height
        :scroll-x="782"
        :pagination="pagination"
      >
        <template #empty>
          <n-empty class="audit-empty" :description="loadError ? '审计记录读取失败' : loading ? '正在读取审计记录…' : '没有匹配的审计记录'">
            <template #icon><n-icon :component="DocumentTextOutline" color="var(--muted)" /></template>
          </n-empty>
        </template>
      </n-data-table>
    </n-card>

    <n-drawer v-model:show="detailModal" width="min(560px, calc(100vw - 48px))" @after-leave="closeDetail">
      <n-drawer-content title="审计详情" closable>
        <div v-if="detailEntry">
          <div class="detail-grid">
            <span class="k">时间</span><time>{{ fmtTs(detailEntry.ts) }}</time>
            <span class="k">来源</span>
            <span>
              <n-tag
                size="small"
                :bordered="false"
                :type="detailEntry.source === 'ai' ? 'warning' : detailEntry.source === 'user' ? 'info' : 'default'"
              >
                {{ detailEntry.source }}
              </n-tag>
            </span>
            <span class="k">操作</span><code>{{ detailEntry.action }}</code>
            <span class="k">服务器</span>
            <span>{{ detailEntry.serverName || detailEntry.serverId || "—" }}</span>
            <template v-if="detailEntry.serverName && detailEntry.serverId">
              <span class="k">服务器 ID</span>
              <code>{{ detailEntry.serverId }}</code>
            </template>
            <span class="k">结果</span>
            <span>
              <n-tag size="small" :bordered="false" :type="displayOutcome(detailEntry).type" class="detail-outcome">
                {{ displayOutcome(detailEntry).label }}
              </n-tag>
            </span>
            <template v-if="detailEntry.action === 'ai_review'">
              <span class="k">原始结果</span>
              <code>{{ detailEntry.outcome }}</code>
            </template>
            <template v-if="detailEntry.requestId">
              <span class="k">请求 ID</span><div><code>{{ detailEntry.requestId }}</code>
                <n-button text type="primary" size="small" style="margin-left:10px" @click="emit('task', detailEntry.requestId)">查看本次任务</n-button>
              </div>
            </template>
            <template v-if="detailEntry.session">
              <span class="k">会话</span>
              <code>{{ detailEntry.session }}</code>
            </template>
          </div>
          <div class="k detail-label">内容</div>
          <pre class="audit-detail">{{ detailEntry.detail || "—" }}</pre>
        </div>
        <template #footer>
          <n-button @click="copyDetail">
            <template #icon><n-icon :component="CopyOutline" /></template>
            复制详情
          </n-button>
        </template>
      </n-drawer-content>
    </n-drawer>
  </div>
</template>

<style scoped>
.audit-page { height: 100%; }
.audit-panel { flex: 1; }
.audit-table { flex: 1; min-height: 200px; }
.audit-toolbar { gap: 8px; flex-wrap: wrap; }
.audit-summary { display: flex; align-items: center; gap: 4px; color: var(--muted); font-size: 13px; margin-inline-start: auto; }
.audit-filter { width: clamp(140px, 15vw, 184px); }
.audit-error { margin-bottom: 10px; }
.audit-empty { padding-block: 40px; }
.audit-table :deep(td.audit-time), .detail-grid time { font: 12px/1.65 var(--mono); font-variant-numeric: tabular-nums; }
.audit-table :deep(.audit-ellipsis), .audit-table :deep(.audit-secondary) {
  display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}
.audit-table :deep(.audit-secondary) { color: var(--muted); font-size: 12px; margin-top: 2px; }
.audit-table :deep(.n-tag) { max-width: 100%; }
.audit-table :deep(.n-tag__content) { min-width: 0; }
.detail-label { margin: 20px 0 8px; }
.audit-detail {
  white-space: pre-wrap; overflow-wrap: anywhere; padding: 12px; background: var(--canvas);
  border-radius: var(--radius-control); font-size: 13px; margin: 0; line-height: 1.65;
}
.detail-grid {
  display: grid;
  grid-template-columns: 72px minmax(0, 1fr);
  overflow-wrap: anywhere;
  row-gap: 14px;
  font-size: 14px;
}
.detail-grid code { font-size: 13px; }
.detail-outcome { height: auto; min-height: 22px; line-height: 1.6; white-space: normal; max-width: 100%; }
.k {
  color: var(--muted);
  font-size: 13px;
}
</style>
