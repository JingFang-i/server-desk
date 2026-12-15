<script setup lang="ts">
import { onBeforeUnmount, ref } from "vue";
import { NButton, NInput, NModal, useMessage } from "naive-ui";
import { api } from "../api";

const message = useMessage();
const visible = ref(false);
const busy = ref(false);
const current = ref("");
const next = ref("");
const repeat = ref("");
const error = ref("");

function clear() {
  visible.value = false;
  current.value = next.value = repeat.value = error.value = "";
}
onBeforeUnmount(clear);

async function submit() {
  if (busy.value || !visible.value) return;
  if (!current.value) error.value = "请输入当前主密码";
  else if (Array.from(next.value).length < 8) error.value = "新主密码至少 8 位";
  else if (next.value === current.value) error.value = "新主密码不能与当前主密码相同";
  else if (repeat.value !== next.value) error.value = "两次输入的新主密码不一致";
  else {
    busy.value = true;
    error.value = "";
    try {
      await api.vaultChangePassword(current.value, next.value);
      clear();
      message.success("主密码已修改，下次手动解锁请使用新密码");
    } catch (e) {
      // 不把原始 IPC 错误带回密码表单。
      current.value = "";
      error.value = e === "当前主密码不正确" ? "当前主密码不正确，请重新输入" : "修改失败，请重新解锁后重试";
    } finally {
      busy.value = false;
    }
  }
}
</script>

<template>
  <n-button size="small" @click="visible = true">修改主密码</n-button>
  <n-modal :show="visible" preset="card" title="修改主密码" style="width:min(420px,92vw)"
    :closable="!busy" :mask-closable="false" :close-on-esc="!busy" @update:show="v => { if (!v && !busy) clear(); }">
    <form class="password-form" novalidate @submit.prevent="submit" @input="error = ''">
      <p>已有凭据、备份和钥匙串设置都会保留。请牢记新密码，遗忘后无法找回。</p>
      <label>当前主密码
        <n-input v-model:value="current" type="password" autofocus :disabled="busy" show-password-on="mousedown"
          placeholder="即使自动解锁也需要验证" :input-props="{ 'aria-label': '当前主密码', autocomplete: 'current-password' }" />
      </label>
      <label>新主密码
        <n-input v-model:value="next" type="password" :disabled="busy" show-password-on="mousedown"
          placeholder="至少 8 位" :input-props="{ 'aria-label': '新主密码', autocomplete: 'new-password' }" />
      </label>
      <label>确认新主密码
        <n-input v-model:value="repeat" type="password" :disabled="busy" show-password-on="mousedown"
          placeholder="再次输入新主密码" :input-props="{ 'aria-label': '确认新主密码', autocomplete: 'new-password' }" />
      </label>
      <span v-if="error" role="alert">{{ error }}</span>
      <footer>
        <n-button :disabled="busy" @click="clear">取消</n-button>
        <n-button attr-type="submit" type="primary" :loading="busy">确认修改</n-button>
      </footer>
    </form>
  </n-modal>
</template>

<style scoped>
.password-form, label { display: grid; gap: 14px; }
label { gap: 6px; }
p { color: var(--muted); font-size: 13px; margin: 0; }
[role=alert] { color: var(--danger); }
footer { display: flex; justify-content: flex-end; gap: 10px; margin-top: 6px; }
</style>
