<script setup lang="ts">
import { computed, ref, shallowRef, watch } from "vue";
import { NAlert, NButton, NEmpty, NInput, NModal, NPopconfirm, NSpin, useMessage } from "naive-ui";
import { listen } from "@tauri-apps/api/event";
import { api, type CommandGrant } from "../api";

const message = useMessage();
const show = ref(false);
const rows = shallowRef<CommandGrant[]>([]);
const query = ref("");
const loading = ref(false);
const failed = ref(false);
const revoking = ref("");
let version = 0;
const visible = computed(() => {
  const key = query.value.trim().toLowerCase();
  return rows.value.filter(row =>
    [row.serverName, row.serverGroup, row.serverAddress, row.command].some(value => value.toLowerCase().includes(key)));
});

async function refresh() {
  if (!show.value) return;
  const request = ++version;
  loading.value = true;
  failed.value = false;
  try {
    const result = await api.commandGrants();
    if (request === version) rows.value = result;
  } catch {
    if (request !== version) return;
    rows.value = [];
    failed.value = true;
  } finally {
    if (request === version) loading.value = false;
  }
}

async function revoke(id: string) {
  if (revoking.value || !show.value) return;
  revoking.value = id;
  try {
    await api.revokeCommandGrant(id);
    message.success("已撤销长期授权");
  } catch (error) {
    if (String(error).includes("授权记录已变化")) {
      message.warning("授权记录已变化，请重新核对列表");
    } else {
      message.error("撤销失败，请重新核对授权列表");
    }
  } finally {
    revoking.value = "";
    await refresh();
  }
}

// 仅在列表打开时读取解密后的展示内容。关闭或锁定时丢弃晚到的响应。
watch(show, (open, _old, cleanup) => {
  if (!open) return;
  const stop = listen("command-grants-updated", refresh).catch(() => undefined);
  cleanup(() => {
    void stop.then(off => off?.()).catch(() => {});
    version++;
    rows.value = [];
    query.value = "";
  });
  void refresh();
});
</script>

<template>
  <n-button secondary @click="show = true">长期授权</n-button>
  <n-modal v-model:show="show" preset="card" title="长期授权" class="command-grants" style="width:min(640px, 92vw)">
    <p class="grant-info">仅对指定服务器上完全相同的命令和参数生效。撤销后，后续请求将重新按当前规则判断。</p>
    <div class="grant-tools">
      <n-input v-model:value="query" clearable placeholder="搜索服务器、分组、账号或命令" />
      <n-button :disabled="loading" @click="refresh">刷新</n-button>
    </div>
    <n-alert v-if="failed" type="error">无法读取长期授权，请解锁后刷新。</n-alert>
    <n-spin v-else :show="loading">
      <div class="grant-list">
        <n-empty v-if="!visible.length && !loading" :description="query.trim() ? '无匹配授权' : '暂无长期授权'" />
        <article v-for="row of visible" :key="row.id" class="grant-row">
          <div>
            <strong>{{ row.serverName }} · {{ row.serverGroup }} · {{ row.serverAddress }}</strong>
            <time :datetime="row.createdAt">{{ new Date(row.createdAt).toLocaleString() }}</time>
          </div>
          <n-popconfirm positive-text="确认撤销" negative-text="取消" @positive-click="revoke(row.id)">
            <template #trigger>
              <n-button size="small" type="error" secondary :loading="revoking === row.id" :disabled="loading || !!revoking">撤销</n-button>
            </template>
            撤销该服务器上这条命令的长期授权？
          </n-popconfirm>
          <pre tabindex="0">{{ row.command }}</pre>
        </article>
      </div>
    </n-spin>
  </n-modal>
</template>

<style scoped>
.grant-info { margin: 0 0 14px; line-height: 1.65; }
.grant-tools { display: flex; gap: 10px; margin-bottom: 12px; }
.grant-list { min-height: 96px; max-height: 55vh; overflow-y: auto; padding-right: 4px; }
.grant-row { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: 8px 16px; padding: 12px 0; }
.grant-row + .grant-row { border-top: 1px solid var(--line-soft); }
.grant-row strong { display: block; overflow-wrap: anywhere; }
.grant-row time { font-size: 12px; color: var(--muted); }
.grant-row pre {
  grid-column: 1 / -1; margin: 0; padding: 10px 12px; white-space: pre-wrap; overflow-wrap: anywhere;
  border: 1px solid var(--line-soft); border-radius: var(--radius-control); background: var(--canvas); font: 13px/1.6 var(--mono);
}
</style>
