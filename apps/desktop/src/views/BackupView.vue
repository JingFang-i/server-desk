<script setup lang="ts">
import { onMounted, ref } from "vue";
import {
  NAlert,
  NButton,
  NCard,
  NIcon,
  NInput,
  NInputNumber,
  NPopconfirm,
  NRadioButton,
  NRadioGroup,
  NSelect,
  NSwitch,
  NTag,
  useDialog,
  useMessage,
} from "naive-ui";
import { FolderOpenOutline, SaveOutline, TimeOutline } from "@vicons/ionicons5";
import { open, save } from "@tauri-apps/plugin-dialog";
import { api, type BackupInfo } from "../api";

const message = useMessage();
const dialog = useDialog();
const info = ref<BackupInfo | null>(null);
const loading = ref(true);
const loadError = ref(false);

// 手动导出
const exportPassword = ref("");
const exportConfirm = ref("");
const exporting = ref(false);

// 手动恢复
const restorePath = ref("");
const restorePassword = ref("");
const restoreMode = ref<"merge" | "overwrite">("merge");
const restoring = ref(false);

// 自动备份
const autoEnabled = ref(false);
const autoKeep = ref(7);
const autoInterval = ref(24);
const savingAuto = ref(false);
const autoRunning = ref(false);

const intervalOptions = [
  { label: "每 6 小时", value: 6 },
  { label: "每 12 小时", value: 12 },
  { label: "每天", value: 24 },
  { label: "每 2 天", value: 48 },
];

async function refresh() {
  loading.value = true;
  loadError.value = false;
  try {
    info.value = await api.backupInfo();
    autoEnabled.value = info.value.settings.enabled;
    autoKeep.value = info.value.settings.keep;
    autoInterval.value = info.value.settings.intervalHours;
  } catch {
    loadError.value = true;
  } finally {
    loading.value = false;
  }
}

function fmtSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function localTime(value: string): string {
  const date = new Date(value);
  return Number.isNaN(+date) ? value : date.toLocaleString("zh-CN", { hour12: false });
}

onMounted(refresh);

async function doExport() {
  if (Array.from(exportPassword.value).length < 8) {
    message.error("备份口令至少 8 位");
    return;
  }
  if (exportPassword.value !== exportConfirm.value) {
    message.error("两次输入的备份口令不一致");
    return;
  }
  const path = await save({
    title: "选择备份保存位置",
    defaultPath: `serverdesk-backup-${new Date().toISOString().slice(0, 10)}.sdbackup`,
    filters: [{ name: "ServerDesk 加密备份", extensions: ["sdbackup"] }],
  });
  if (!path) return;
  exporting.value = true;
  try {
    const r = await api.backupExport(path, exportPassword.value);
    message.success(`已导出 ${r.count} 台服务器（凭据已加密）→ ${r.path}`);
    exportPassword.value = "";
    exportConfirm.value = "";
  } catch (e) {
    message.error(String(e));
  } finally {
    exporting.value = false;
  }
}

async function pickFile() {
  const path = await open({
    title: "选择备份文件",
    multiple: false,
    filters: [{ name: "ServerDesk 加密备份", extensions: ["sdbackup"] }],
  });
  if (typeof path === "string") restorePath.value = path;
}

function requestRestore() {
  if (restoring.value) return;
  if (!restorePath.value) {
    message.error("请先选择备份文件");
    return;
  }
  if (!restorePassword.value) {
    message.error("请输入备份口令");
    return;
  }
  if (restoreMode.value === "overwrite") {
    dialog.warning({
      title: "覆盖恢复服务器资产",
      content: "当前服务器资产和已保存的 SSH 主机指纹将被清空，然后导入所选备份。",
      positiveText: "覆盖恢复",
      negativeText: "取消",
      onPositiveClick: () => doRestore("overwrite"),
    });
    return;
  }
  void doRestore("merge");
}

async function doRestore(mode: "merge" | "overwrite") {
  if (restoring.value) return;
  restoring.value = true;
  try {
    const r = await api.backupRestore(restorePath.value, restorePassword.value, mode);
    message.success(`恢复完成：${r.imported} 台服务器（${r.mode === "merge" ? "合并" : "覆盖"}）`);
    restorePassword.value = "";
    restorePath.value = "";
  } catch (e) {
    message.error(String(e));
  } finally {
    restoring.value = false;
  }
}

async function saveAuto() {
  savingAuto.value = true;
  try {
    info.value = await api.autoBackupSaveSettings(autoEnabled.value, autoKeep.value, autoInterval.value);
    message.success(
      autoEnabled.value
        ? `自动备份已开启：每 ${autoInterval.value} 小时一次，保留最近 ${autoKeep.value} 份`
        : "自动备份已关闭"
    );
  } catch (e) {
    message.error(String(e));
  } finally {
    savingAuto.value = false;
  }
}

async function runAutoNow() {
  autoRunning.value = true;
  try {
    const path = await api.autoBackupNow();
    message.success(`备份完成 → ${path}`);
    refresh();
  } catch (e) {
    message.error(String(e));
  } finally {
    autoRunning.value = false;
  }
}

async function restoreAuto(name: string) {
  try {
    const r = await api.autoBackupRestore(name, "merge");
    message.success(`恢复完成：${r.imported} 台服务器（合并）`);
  } catch (e) {
    message.error(String(e));
  }
}

async function deleteAuto(name: string) {
  try {
    await api.autoBackupDelete(name);
    message.success("已删除");
    refresh();
  } catch (e) {
    message.error(String(e));
  }
}
</script>

<template>
  <div class="page backup-page">
    <n-card size="small">
      <template #header>
        <h2 class="section-title"><n-icon :component="SaveOutline" aria-hidden="true" />导出加密备份</h2>
      </template>
      <div class="row">
        <span class="lab">备份口令</span>
        <n-input
          v-model:value="exportPassword"
          type="password"
          show-password-on="click"
          placeholder="设置至少 8 位的口令"
          :input-props="{ 'aria-label': '导出备份口令', autocomplete: 'new-password' }"
        />
      </div>
      <div class="row">
        <span class="lab">确认口令</span>
        <n-input
          v-model:value="exportConfirm"
          type="password"
          show-password-on="click"
          placeholder="再次输入备份口令"
          :input-props="{ 'aria-label': '确认备份口令', autocomplete: 'new-password' }"
        />
      </div>
      <div class="row">
        <span class="lab">加密方式</span>
        <n-tag size="small" :bordered="false">AES-256-GCM · v2</n-tag>
      </div>
      <template #footer>
        <p class="desc">新版备份可迁移到其他设备。先在新设备创建并解锁保险库，再用备份口令恢复服务器和凭据。请单独妥善保管口令。</p>
        <n-button type="primary" :loading="exporting" @click="doExport">选择位置并导出</n-button>
      </template>
    </n-card>

    <n-card size="small">
      <template #header>
        <h2 class="section-title"><n-icon :component="FolderOpenOutline" aria-hidden="true" />从备份文件恢复</h2>
      </template>
      <div class="row">
        <span class="lab">备份文件</span>
        <n-input v-model:value="restorePath" readonly placeholder="尚未选择" :input-props="{ 'aria-label': '备份文件' }" />
        <n-button @click="pickFile">选择文件…</n-button>
      </div>
      <div class="row">
        <span class="lab">备份口令</span>
        <n-input
          v-model:value="restorePassword"
          type="password"
          show-password-on="click"
          placeholder="输入导出时设置的口令"
          :input-props="{ 'aria-label': '恢复备份口令', autocomplete: 'off' }"
        />
      </div>
      <div class="row">
        <span class="lab">恢复模式</span>
        <n-radio-group v-model:value="restoreMode" aria-label="恢复模式">
          <n-radio-button value="merge">合并</n-radio-button>
          <n-radio-button value="overwrite">覆盖</n-radio-button>
        </n-radio-group>
      </div>
      <template #footer>
        <p class="desc">旧版 v1 文件只能在原保险库恢复。迁移前，请在原设备重新导出 v2 文件。</p>
        <p class="desc" :class="{ warning: restoreMode === 'overwrite' }" aria-live="polite">{{ restoreMode === "overwrite"
          ? "覆盖会先清空现有服务器资产和已保存的 SSH 主机指纹，再导入备份。"
          : "合并会更新 ID 相同的服务器，添加备份中的新服务器，保留其余服务器。" }}</p>
        <n-button :type="restoreMode === 'overwrite' ? 'warning' : 'primary'" :secondary="restoreMode === 'merge'"
          :loading="restoring" @click="requestRestore">
          {{ restoreMode === "overwrite" ? "覆盖恢复…" : "合并恢复" }}
        </n-button>
      </template>
    </n-card>

    <n-card class="automatic" size="small">
      <template #header>
        <h2 class="section-title"><n-icon :component="TimeOutline" aria-hidden="true" />本机自动备份</h2>
      </template>
      <template #header-extra>
        <div class="schedule-toggle">
          定时备份
          <n-switch v-model:value="autoEnabled" aria-label="开启定时自动备份" />
        </div>
      </template>
      <p class="desc">应用运行且保险库解锁时自动备份到本机。自动备份仅供原保险库恢复。换机或重置保险库前，请另行导出 v2 备份。</p>
      <div class="schedule">
        <div class="row">
          <span class="lab">备份周期</span>
          <n-select v-model:value="autoInterval" :options="intervalOptions" aria-label="备份周期" style="width: 140px" />
        </div>
        <div class="row">
          <span class="lab">保留份数</span>
          <n-input-number v-model:value="autoKeep" :min="1" :max="50" :input-props="{ 'aria-label': '保留份数' }" style="width: 110px" />
        </div>
      </div>
      <div class="toolbar">
        <n-button type="primary" :loading="savingAuto" @click="saveAuto">保存自动备份设置</n-button>
        <n-button :loading="autoRunning" @click="runAutoNow">立即备份一次</n-button>
        <span v-if="info?.settings.lastRun" class="last-run">上次自动备份 {{ localTime(info.settings.lastRun) }}</span>
      </div>

      <n-alert v-if="loadError" type="error" title="暂时无法读取自动备份">
        <n-button size="tiny" secondary @click="refresh">重试</n-button>
      </n-alert>
      <div v-else-if="info?.files.length" class="filelist">
        <div v-for="f in info.files" :key="f.name" class="filerow">
          <span class="fname">auto-{{ f.createdAt }}</span>
          <span class="fsize">{{ fmtSize(f.sizeBytes) }}</span>
          <n-popconfirm @positive-click="restoreAuto(f.name)">
            <template #trigger>
              <n-button size="small" secondary>恢复（合并）</n-button>
            </template>
            将 auto-{{ f.createdAt }} 的备份内容按 ID 合并到当前数据？
          </n-popconfirm>
          <n-popconfirm @positive-click="deleteAuto(f.name)">
            <template #trigger>
              <n-button size="small" type="error" quaternary>删除</n-button>
            </template>
            确认删除自动备份 auto-{{ f.createdAt }}？
          </n-popconfirm>
        </div>
      </div>
      <p v-else class="empty-files" role="status">{{ loading ? "正在读取自动备份…" : "暂无自动备份文件" }}</p>
    </n-card>
  </div>
</template>

<style scoped>
.backup-page {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 360px), 1fr));
  max-width: 1060px;
  margin-inline: auto;
}
.backup-page > .n-card { min-width: 0; }
.section-title, .row, .schedule-toggle, .filerow {
  display: flex;
  align-items: center;
  gap: 10px;
}
.section-title {
  margin: 0;
  font-size: 16px;
  font-weight: 600;
}
.section-title .n-icon { color: var(--accent); font-size: 19px; }
.row { min-height: 34px; }
.row + .row { margin-top: 12px; }
.row > .n-input { flex: 1; min-width: 0; }
.lab, .schedule-toggle { font-size: 13px; color: var(--emphasis); }
.lab { flex: none; }
.desc, .last-run, .empty-files, .fsize {
  margin: 0;
  font-size: 12px;
  color: var(--muted);
  line-height: 1.65;
}
.desc { margin-bottom: 14px; }
.desc.warning { color: var(--warning); }
.automatic { grid-column: 1 / -1; }
.schedule {
  display: flex;
  flex-wrap: wrap;
  gap: 12px 28px;
  margin-bottom: 16px;
}
.schedule .row { margin-top: 0; }
.last-run { margin-inline-start: auto; overflow-wrap: anywhere; }
.toolbar { margin-bottom: 16px; }
.filelist, .empty-files {
  border-top: 1px solid var(--line);
  padding-top: 10px;
}
.filerow {
  flex-wrap: wrap;
  padding: 8px 0;
}
.filerow + .filerow { border-top: 1px solid var(--line-soft); }
.fname {
  font-family: var(--mono);
  font-size: 12px;
  overflow-wrap: anywhere;
}
.fsize { margin-right: auto; font-variant-numeric: tabular-nums; }
</style>
