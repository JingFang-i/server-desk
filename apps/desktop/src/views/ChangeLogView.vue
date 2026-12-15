<script setup lang="ts">
import { computed, h, onMounted, ref, watch } from "vue";
import {
  NButton,
  NDatePicker,
  NPagination,
  NCard,
  NDataTable,
  NEmpty,
  NIcon,
  NSelect,
  NTag,
  useDialog,
  useMessage,
  type DataTableColumns,
} from "naive-ui";
import { DocumentsOutline, GitCompareOutline, RefreshOutline } from "@vicons/ionicons5";
import { auditDates } from "../api/auditDates";
import HistoryCleanup from "../components/HistoryCleanup.vue";
import { api, type AuditEntry, type FileBackupMeta, type ServerConfig } from "../api";

const message = useMessage();
const dialog = useDialog();

const backups = ref<FileBackupMeta[]>([]);
const changes = ref<AuditEntry[]>([]);
const servers = ref<ServerConfig[]>([]);
const props = defineProps<{ backupId?: string }>();
const emit = defineEmits<{ task: [id: string] }>();
const backupFilter = ref(props.backupId ?? "");
const page = ref(1);
const total = ref(0);
const dateRange = ref<[number, number] | null>(null);
const pageSize = 30;
let version = 0;
const loading = ref(false);
const serverFilter = ref<string | null>(null);

/** id → 当前名称：服务器已删除时退回显示 id */
const serverNames = computed(() => {
  const m = new Map<string, string>();
  for (const s of servers.value) m.set(s.id, s.name);
  return m;
});
function nameOf(id: string | null | undefined): string {
  if (!id) return "—";
  return serverNames.value.get(id) ?? id;
}

const serverOptions = computed(() => {
  const ids = new Set<string>();
  for (const s of servers.value) ids.add(s.id);
  for (const b of backups.value) ids.add(b.serverId);
  for (const c of changes.value) if (c.serverId) ids.add(c.serverId);
  return [...ids].map((id) => ({ label: nameOf(id), value: id }));
});

const displayBackups = computed(() => backups.value.filter(b =>
  (!serverFilter.value || b.serverId === serverFilter.value) && (!backupFilter.value || b.id === backupFilter.value)
));

watch([serverFilter, dateRange], () => {
  page.value = 1;
  void refresh();
});

function fmtTs(ts: string): string {
  const d = new Date(/Z|[+-]/.test(ts) ? ts : ts.replace(" ", "T") + "Z");
  return isNaN(+d) ? ts : d.toLocaleString("zh-CN", { hour12: false });
}

const backupColumns: DataTableColumns<FileBackupMeta> = [
  { title: "备份时间", key: "ts", width: 106, className: "event-time", render: (r) => fmtTs(r.ts) },
  {
    title: "服务器",
    key: "serverId",
    width: 148,
    render: (r) => [
      h("strong", nameOf(r.serverId)),
      h("code", { class: "server-id", title: r.serverId }, r.serverId),
    ],
  },
  {
    title: "加密状态",
    key: "encrypted",
    width: 84,
    render: (r) =>
      h(
        NTag,
        { size: "small", bordered: false, type: r.encrypted ? "success" : "warning" },
        { default: () => (r.encrypted ? "已加密" : "旧明文") }
      ),
  },
  {
    title: "原文件路径",
    key: "path",
    minWidth: 220,
    render: (r) => h("code", r.path),
  },
  { title: "大小", key: "sizeBytes", width: 112, align: "right", render: (r) => `${r.sizeBytes} B` },
  {
    title: "",
    key: "actions",
    width: 84,
    fixed: "right",
    align: "center",
    render: (r) =>
      h(
        NButton,
        { size: "small", type: "warning", secondary: true, onClick: () => askRestore(r) },
        { default: () => "回滚" }
      ),
  },
];

const changeColumns: DataTableColumns<AuditEntry> = [
  { title: "时间", key: "ts", width: 106, className: "event-time", render: (r) => fmtTs(r.ts) },
  {
    title: "来源",
    key: "source",
    width: 80,
    render: (r) =>
      h(
        NTag,
        { size: "small", bordered: false, type: r.source === "ai" ? "warning" : "default" },
        { default: () => r.source }
      ),
  },
  {
    title: "服务器",
    key: "serverName",
    width: 148,
    render: (r) => r.serverName || nameOf(r.serverId),
  },
  {
    title: "操作 / 内容",
    key: "action",
    minWidth: 260,
    render: (r) => [
      h("code", r.action),
      h("code", { class: "change-detail" }, r.detail || "—"),
    ],
  },
  {
    title: "结果",
    key: "outcome",
    width: 152,
    render: (r) => [
      h("code", { class: r.ok ? "succeeded" : "not-succeeded" }, r.outcome),
      r.requestId ? h(NButton, { size: "tiny", text: true, type: "primary", onClick: () => emit("task", r.requestId) },
        { default: () => "查看任务" }) : null,
    ],
  },
];

const historyScope = computed(() => ({
  changesOnly: true, serverId: serverFilter.value ?? undefined, ...auditDates(dateRange.value),
}));
const loadError = ref(false);

function afterCleanup() {
  page.value = 1;
  changes.value = [];
  total.value = 0;
  void refresh();
}

async function refresh() {
  const current = ++version;
  loading.value = true;
  loadError.value = false;
  try {
    const [history, assets, files] = await Promise.all([
      api.auditPage(page.value, pageSize, undefined, undefined, undefined, historyScope.value),
      api.listServers(),
      api.fileBackupsList().catch(e => {
        if (current === version) message.error(String(e));
        return [];
      }),
    ]);
    if (current !== version) return;
    changes.value = history.entries;
    total.value = history.total;
    backups.value = files;
    servers.value = assets.servers;
  } catch (e) {
    if (current === version) {
      loadError.value = true;
      message.error(String(e));
    }
  } finally {
    if (current === version) loading.value = false;
  }
}

function askRestore(b: FileBackupMeta) {
  dialog.warning({
    title: "回滚文件",
    content: `将用备份 ${b.id}（${fmtTs(b.ts)}，${b.sizeBytes} 字节）覆盖服务器「${nameOf(b.serverId)}」上的文件「${b.path}」。确认回滚？`,
    positiveText: "回滚",
    negativeText: "取消",
    onPositiveClick: async () => {
      try {
        const n = await api.fileBackupRestore(b.serverId, b.id);
        message.success(`已回滚 ${b.path}（${n} 字节）`);
        refresh();
      } catch (e) {
        message.error(String(e));
      }
    },
  });
}

onMounted(refresh);
</script>

<template>
  <div class="page change-page">
    <div class="toolbar">
      <n-select
        v-model:value="serverFilter"
        :options="serverOptions"
        aria-label="按服务器筛选"
        clearable
        filterable
        placeholder="全部服务器"
        class="server-filter"
      />
      <n-button v-if="backupFilter" secondary @click="backupFilter = ''">显示全部备份</n-button>
      <HistoryCleanup :scope="historyScope" :disabled="loading || loadError || !total" @cleared="afterCleanup" />
      <n-button :loading="loading" @click="refresh">
        <template #icon><n-icon :component="RefreshOutline" /></template>
        刷新
      </n-button>
    </div>

    <n-card size="small">
      <template #header>写入前备份 <span class="total">{{ displayBackups.length }}</span></template>
      <template #header-extra><span class="hint">可回滚到备份时的文件内容</span></template>
      <n-empty v-if="!displayBackups.length" :description="loading ? '正在读取备份…' : backupFilter ? '未找到关联备份，请检查备份索引或筛选条件。' : '暂无备份。AI 通过 write_file 修改文件时会自动留存原文件。'">
        <template #icon><n-icon :component="DocumentsOutline" color="var(--muted)" /></template>
      </n-empty>
      <n-data-table
        v-else
        :columns="backupColumns"
        :data="displayBackups"
        :bordered="false"
        size="small"
        :row-key="(r: FileBackupMeta) => r.id"
        :scroll-x="754"
        :max-height="300"
      />
    </n-card>

    <n-card size="small">
      <template #header>变更事件 <span class="total">{{ total }}</span></template>
      <template #header-extra><n-date-picker v-model:value="dateRange" type="daterange" clearable size="small" style="max-width:280px" /></template>
      <n-empty v-if="!changes.length" :description="loading ? '正在读取变更…' : '暂无变更事件'">
        <template #icon><n-icon :component="GitCompareOutline" color="var(--muted)" /></template>
      </n-empty>
      <n-data-table
        v-else
        :columns="changeColumns"
        :data="changes"
        :bordered="false"
        size="small"
        :row-key="(r: AuditEntry) => r.id"
        :scroll-x="746"
        :max-height="320"
      />
      <n-pagination v-if="total > pageSize" :page="page" :page-size="pageSize" :item-count="total"
        style="justify-content:flex-end;margin-top:12px" @update:page="page = $event; refresh()" />
    </n-card>
  </div>
</template>

<style scoped>
.server-filter { width: min(240px, 60%); margin-inline-end: auto; }
.total { margin-inline-start: 6px; color: var(--muted); font: 13px var(--mono); }
.n-empty { padding: 18px 0 26px; }
.change-page :deep(.n-data-table-td) { overflow-wrap: anywhere; font-variant-numeric: tabular-nums; }
.change-page :deep(td.event-time), .change-page :deep(code) { font: 12px/1.65 var(--mono); }
.change-page :deep(.server-id), .change-page :deep(.change-detail) { display: block; color: var(--muted); margin-top: 2px; }
.change-page :deep(.server-id) { white-space: nowrap; text-overflow: ellipsis; overflow: hidden; }
.change-page :deep(.succeeded) { color: var(--success); }
.change-page :deep(.not-succeeded) { color: var(--danger); }
</style>
