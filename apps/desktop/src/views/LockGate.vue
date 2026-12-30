<script setup lang="ts">
import { ref } from "vue";
import { NButton, NIcon, NInput, NPopconfirm, useMessage } from "naive-ui";
import { LockClosedOutline, LockOpenOutline } from "@vicons/ionicons5";
import ServerRack from "../components/ServerRack.vue";
import logoUrl from "../assets/logo.png";
import { api, type VaultStatus } from "../api";

const props = defineProps<{ status: VaultStatus }>();
const emit = defineEmits<{ unlocked: [] }>();

const message = useMessage();
const password = ref("");
const confirm = ref("");
const busy = ref(false);
const resetText = ref("");
const showReset = ref(false);

async function submit() {
  if (busy.value) return;
  if (!password.value) {
    message.error("请输入主密码");
    return;
  }
  busy.value = true;
  try {
    if (!props.status.initialized) {
      // 首次设置主密码
      if (Array.from(password.value).length < 8) {
        message.error("主密码至少 8 位");
        return;
      }
      if (password.value !== confirm.value) {
        message.error("两次输入的主密码不一致");
        return;
      }
      const migration = await api.vaultSetup(password.value);
      if (migration) message.info(migration, { duration: 6000 });
      message.success("主密码已设置，保险库已解锁");
      password.value = "";
      confirm.value = "";
      emit("unlocked");
    } else {
      const migration = await api.vaultUnlock(password.value);
      if (migration) message.info(migration, { duration: 6000 });
      message.success("保险库已解锁");
      password.value = "";
      emit("unlocked");
    }
  } catch (e) {
    message.error(String(e));
  } finally {
    busy.value = false;
  }
}

async function doReset() {
  if (busy.value) return;
  if (resetText.value !== "RESET") {
    message.error('请输入大写 RESET 以确认');
    return;
  }
  busy.value = true;
  try {
    const snapshot = await api.vaultReset();
    message.success(`已重置。重置前数据已快照到：${snapshot}`, { duration: 12000 });
    resetText.value = "";
    showReset.value = false;
    emit("unlocked"); // 重置后 status.initialized 变为 false，父组件会刷新
    window.location.reload();
  } catch (e) {
    message.error(String(e));
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="lockgate">
    <div class="lock-panel">
      <div class="lock-brand">
        <div class="brand"><img :src="logoUrl" class="brand-logo" alt="" /><span class="brand-title">ServerDesk</span></div>
        <ServerRack />
      </div>
      <section class="lock-controls" aria-labelledby="lock-title">
        <header v-if="showReset" class="lock-heading">
          <h1 id="lock-title">重置保险库</h1>
        </header>
        <header v-else class="lock-heading">
          <h1 id="lock-title">{{ status.initialized ? "保险库已锁定" : "设置主密码" }}</h1>
          <p>{{ status.initialized
            ? "输入主密码，继续管理服务器。"
            : "主密码用于加密服务器凭据。主密码遗忘后，只能重置保险库并清空数据。" }}</p>
        </header>
        <form v-if="!showReset" class="lockform" novalidate @submit.prevent="submit">
          <n-input
            v-model:value="password"
            type="password"
            show-password-on="click"
            size="large" autofocus
            :placeholder="status.initialized ? '主密码' : '设置主密码（至少 8 位）'"
            :input-props="{ 'aria-label': '主密码', autocomplete: status.initialized ? 'current-password' : 'new-password' }"
          >
            <template #prefix><n-icon :component="LockClosedOutline" /></template>
          </n-input>
          <n-input
            v-if="!status.initialized" size="large"
            v-model:value="confirm"
            type="password"
            show-password-on="click"
            placeholder="再次输入主密码"
            :input-props="{ 'aria-label': '确认主密码', autocomplete: 'new-password' }"
          >
            <template #prefix><n-icon :component="LockClosedOutline" /></template>
          </n-input>
          <n-button attr-type="submit" type="primary" block strong size="large" :loading="busy">
            <template #icon><n-icon :component="LockOpenOutline" /></template>
            {{ status.initialized ? "解锁保险库" : "设置主密码并开始使用" }}
          </n-button>
        </form>

        <div v-if="status.initialized && !showReset" class="lockfoot">
          <n-popconfirm positive-text="继续重置" negative-text="取消" @positive-click="password = ''; showReset = true">
            <template #trigger>
              <n-button text class="linklike">忘记主密码？</n-button>
            </template>
            <div class="reset-confirm">重置会删除全部服务器记录与凭据。重置前会自动保存数据库快照到数据目录的 backups/ 下。确定继续？</div>
          </n-popconfirm>
        </div>

        <div v-if="showReset" class="resetbox">
          <p>
            此操作将删除<b>全部</b>服务器资产与凭据。
            重置前会自动保存一份数据库快照（可用旧主密码解密或直接替换回滚），
            但界面上的数据仍会清空。输入大写 <code>RESET</code> 确认：
          </p>
          <n-input v-model:value="resetText" autofocus placeholder="RESET" :input-props="{ 'aria-label': '重置确认文字' }" />
          <n-button type="error" block :loading="busy" :disabled="resetText !== 'RESET'" @click="doReset">
            我已知晓后果，清空全部数据
          </n-button>
          <n-button block :disabled="busy" @click="showReset = false; resetText = ''">取消重置</n-button>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
.lockgate {
  position: relative;
  z-index: 1;
  min-height: 100%;
  display: grid;
  place-items: center;
  padding: 48px 24px;
  background: transparent;
}
.lock-panel {
  position: relative;
  width: min(100%, 740px);
  display: grid;
  grid-template-columns: 42% 1fr;
  align-items: stretch;
  background: linear-gradient(155deg, rgba(14, 24, 42, 0.78), rgba(8, 15, 28, 0.86));
  backdrop-filter: blur(22px);
  -webkit-backdrop-filter: blur(22px);
  border: 1px solid rgba(124, 198, 255, 0.32);
  border-radius: 18px;
  overflow: hidden;
  box-shadow: 0 32px 76px -20px rgba(0, 0, 0, 0.88), 0 0 46px -14px rgba(92, 200, 255, 0.36), inset 0 1px 0 rgba(210, 238, 255, 0.28);
}
.lock-brand {
  background: linear-gradient(140deg, #223b60, #15243e);
  display: flex;
  flex-direction: column;
  justify-content: center;
  align-items: center;
  gap: 4px;
  border-right: 1px solid var(--line);
}
.lock-brand .brand { gap: 6px; }
.lock-brand .brand-title { font-size: 23px; }
.lock-brand .brand-logo { width: 46px; height: 46px; }
.lock-brand .rack { width: 100%; mask-image: radial-gradient(ellipse, black 49%, transparent 74%); }
.lock-controls { padding: 44px 38px; align-self: center; min-width: 0; }
.lock-heading h1 { font-size: 24px; line-height: 1.4; margin: 0; }
.lock-heading p { color: var(--muted); margin: 8px 0 24px; line-height: 1.7; }
.lockform { display: grid; gap: 14px; }
.lockform .n-input .n-icon { color: var(--muted); }
.lockfoot { margin-top: 20px; text-align: center; }
.linklike { color: var(--muted); font-size: 13px; }
.linklike:hover { color: var(--accent); }
.reset-confirm { max-width: 300px; line-height: 1.7; }
.resetbox {
  border-top: 1px solid var(--control-line); padding-top: 16px; margin-top: 16px;
  display: grid; gap: 10px;
}
.resetbox p { margin: 0; font-size: 13px; line-height: 1.7; color: var(--emphasis); }
.resetbox b, .resetbox code { color: var(--danger); font-weight: 600; }
@media (max-width: 670px) {
  .lock-panel { display: block; max-width: 410px; }
  .lock-brand { padding-block: 12px; border-right: none; }
  .lock-brand .rack { display: none; }
  .lock-controls { padding: 28px 24px; }
}
</style>
