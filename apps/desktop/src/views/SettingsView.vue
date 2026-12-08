<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  NButton,
  NCard,
  NEmpty,
  NInput,
  NInputNumber,
  NSelect,
  NSwitch,
  NTag,
  useMessage,
  type SelectOption,
} from "naive-ui";
import { getVersion } from "@tauri-apps/api/app";
import UpdatePrompt from "../components/UpdatePrompt.vue";
import { api, type GuardInfo, type GuardRules, type McpInfo, type ReviewConfig, type ReviewEntry, type ReviewInfo, type ReviewProtocol, type ReviewTestResult, type VaultStatus } from "../api";
import { CHIME_OPTIONS, currentChime, alertAudioState, ensureAudio, setChime } from "../alert";
import { notifyPermission, notifyPermissionState } from "../notifyStatus";
import { useServersStore } from "../stores/servers";

const message = useMessage();
const serversStore = useServersStore();
const isMac = /Mac/.test(navigator.platform);
const status = ref<VaultStatus | null>(null);
const autoLockMinutes = ref<number>(0);
const keychain = ref(false);
const saving = ref(false);

const guard = ref<GuardInfo | null>(null);
const denyText = ref("");
const approvalText = ref("");
const whitelistMode = ref(false);
const whitelistText = ref("");
const readonly = ref(false);
const ratePerMin = ref<number>(30);
const strictGroups = ref<string[]>([]);
const savingRules = ref(false);
const mcpInfo = ref<McpInfo | null>(null);

// ---------- 设置项目录（左侧锚点导航） ----------
const sections = [
  { id: "sec-vault", label: "保险库安全" },
  { id: "sec-alerts", label: "审批提醒与声音" },
  { id: "sec-mcp", label: "AI 管线（MCP 接入）" },
  { id: "sec-policy", label: "AI 高级策略" },
  { id: "sec-review", label: "AI 智能审查" },
  { id: "sec-rules", label: "命令安全规则" },
  { id: "sec-update", label: "应用更新" },
];
const activeSection = ref("sec-vault");
let sectionObserver: IntersectionObserver | undefined;

/** 点击目录：平滑滚动到对应卡片 */
function jumpTo(id: string) {
  activeSection.value = id;
  const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  document.getElementById(id)?.scrollIntoView({ behavior: reduceMotion ? "auto" : "smooth", block: "start" });
}

// ---------- 审批提醒与声音 ----------
// 「提示音一定会响」的两个前提都在这里显式管理：
// 1) 应用内提示音：受自动播放策略约束，需一次用户手势（点击启用并试听）
// 2) 系统通知（后台可达、带声音）：macOS 需用户授权，未授权时给出申请入口
const notifyPerm = notifyPermissionState;
const audio = alertAudioState;
const chime = ref(currentChime());
const chimeOptions: SelectOption[] = CHIME_OPTIONS.map((o) => ({
  label: o.label,
  value: o.value,
}));

/** 切换提示音风格：立即生效并试听一声 */
function changeChime(v: string) {
  setChime(v);
  void ensureAudio();
}

async function loadAlertStatus() {
  await notifyPermission();
}

async function enableSound() {
  if (await ensureAudio()) message.success("提示音已启用（刚才那声就是试听）");
  else message.error("启用失败：请检查系统音量与输出设备后重试");
}

async function requestPerm() {
  const status = await notifyPermission(true);
  if (status === "granted") message.success("系统通知已授权");
  else if (status === "denied")
    message.warning("授权被拒绝：请到系统设置 → 通知 → ServerDesk 手动允许");
}

// AI 实时活动悬浮窗：持久化开关（关掉后下次启动不再自动出现）
const floatEnabled = ref(true);
let unlistenFloat: UnlistenFn | undefined;

async function loadFloatEnabled() {
  try {
    floatEnabled.value = await api.getFloatEnabled();
  } catch {
    /* 后端未就绪时保持默认开启 */
  }
}

async function toggleFloat(enabled: boolean) {
  try {
    await api.setFloatEnabled(enabled);
    floatEnabled.value = enabled;
    message.success(
      enabled ? "悬浮窗已开启（右下角）" : "悬浮窗已关闭；下次启动不再自动出现，可从托盘或这里再打开"
    );
  } catch (e) {
    floatEnabled.value = !enabled; // 失败回滚开关
    message.error(String(e));
  }
}

/** 试听原生系统音：不经过 WebView 音频上下文，验证系统输出通道 */
async function playSystemSound() {
  try {
    await api.playAlertSound();
    message.info("已播放系统提示音（Glass）；听不到请检查系统音量与输出设备");
  } catch (e) {
    message.error(String(e));
  }
}

const testingNotify = ref(false);
/** 测试结果留在页面上（toast 一闪就没了，而这条信息要边切应用边看） */
const notifyTestInfo = ref<{ ok: boolean; text: string } | null>(null);

/** 发送一条测试通知：把「系统通知到底通不通」当场验证清楚 */
async function testNotification() {
  testingNotify.value = true;
  notifyTestInfo.value = null;
  try {
    notifyTestInfo.value = { ok: true, text: await api.approvalNotificationTest() };
  } catch (e) {
    notifyTestInfo.value = { ok: false, text: String(e) };
  } finally {
    testingNotify.value = false;
  }
}

// ---------- AI 智能审查（R8） ----------
const rv = ref<ReviewInfo | null>(null);
const rvEnabled = ref(false);
const rvProtocol = ref<ReviewProtocol>("openaicompat");
const rvBaseUrl = ref("");
const rvModel = ref("");
const rvKeyInput = ref("");
const rvTimeoutMs = ref(4000);
const rvMaxTokens = ref(120);
const rvFailurePolicy = ref("escalate");
const rvDenyMode = ref("escalate");
const rvSendCtx = ref(false);
const rvSystemPrompt = ref("");
const rvDefaultPrompt = ref("");
const rvSaving = ref(false);
const rvTesting = ref(false);
const rvTestResult = ref<ReviewTestResult | null>(null);
const rvRecent = ref<ReviewEntry[]>([]);
const rvRecentLoading = ref(false);
let rvDraftVersion = 0;

const providerPresets: {
  label: string; baseUrl: string; model: string; protocol?: ReviewProtocol; timeoutMs?: number; maxTokens?: number;
}[] = [
  { label: "本地 Ollama（零出网）", baseUrl: "http://127.0.0.1:11434/v1", model: "openbmb/minicpm5-2b:latest", timeoutMs: 15000, maxTokens: 1024 },
  { label: "LM Studio（零出网）", baseUrl: "http://127.0.0.1:1234/v1", model: "" },
  { label: "DeepSeek", baseUrl: "https://api.deepseek.com/v1", model: "deepseek-chat" },
  { label: "月之暗面 Kimi", baseUrl: "https://api.moonshot.cn/v1", model: "moonshot-v1-8k" },
  { label: "智谱 GLM", baseUrl: "https://open.bigmodel.cn/api/paas/v4", model: "glm-4-flash" },
  { label: "硅基流动", baseUrl: "https://api.siliconflow.cn/v1", model: "deepseek-ai/DeepSeek-V3" },
  { label: "OpenAI", baseUrl: "https://api.openai.com/v1", model: "gpt-4o-mini" },
  { label: "Anthropic Claude", baseUrl: "https://api.anthropic.com", model: "claude-sonnet-4-5", protocol: "anthropic" },
  { label: "自定义", baseUrl: "", model: "" },
];
const presetOptions = providerPresets.map((p) => ({ label: p.label, value: p.label }));
const protocolOptions = [
  { label: "OpenAI Chat Completions", value: "openaicompat" },
  { label: "Anthropic Messages", value: "anthropic" },
];

function applyPreset(label: string) {
  const p = providerPresets.find((x) => x.label === label);
  if (!p) return;
  if (p.baseUrl) rvBaseUrl.value = p.baseUrl;
  if (p.baseUrl) rvModel.value = p.model;
  rvProtocol.value = p.protocol ?? "openaicompat";
  if (p.timeoutMs !== undefined) rvTimeoutMs.value = p.timeoutMs;
  if (p.maxTokens !== undefined) rvMaxTokens.value = p.maxTokens;
}

const failurePolicyOptions = [
  { label: "转人工审批（推荐）", value: "escalate" },
  { label: "按静态规则放行", value: "allow" },
  { label: "直接拒绝", value: "block" },
];
const denyModeOptions = [
  { label: "转人工审批（推荐）", value: "escalate" },
  { label: "直接拒绝", value: "reject" },
];

function verdictTagType(v: string): "success" | "warning" | "error" | "default" {
  if (v === "allow") return "success";
  if (v === "review" || v === "approval" || v === "error") return "warning";
  if (v === "deny" || v === "blocked") return "error";
  return "default";
}

const verdictLabels: Record<string, string> = {
  allow: "放行", review: "建议审批", deny: "建议拒绝", error: "降级",
  skipped: "未送审", approval: "需审批", blocked: "已拦截",
};

function fillReviewForm(info: ReviewInfo) {
  rv.value = info;
  rvEnabled.value = info.enabled;
  rvProtocol.value = info.protocol;
  rvBaseUrl.value = info.baseUrl;
  rvModel.value = info.model;
  rvTimeoutMs.value = info.timeoutMs;
  rvMaxTokens.value = info.maxTokens;
  rvFailurePolicy.value = info.failurePolicy;
  rvDenyMode.value = info.denyMode;
  rvSendCtx.value = info.sendServerContext;
  rvDefaultPrompt.value = info.defaultSystemPrompt;
  rvSystemPrompt.value = info.systemPrompt.trim() || info.defaultSystemPrompt;
  rvKeyInput.value = "";
}

async function loadReview() {
  try {
    fillReviewForm(await api.aiReviewInfo());
    await refreshReviewRecords();
  } catch (e) {
    message.error(String(e));
  }
}

async function refreshReviewRecords() {
  rvRecentLoading.value = true;
  try {
    rvRecent.value = await api.aiReviewRecent(20);
  } catch (e) {
    message.error(String(e));
  } finally {
    rvRecentLoading.value = false;
  }
}

/**
 * 系统提示词相对后端保存值是否被改过。
 * 为空视为「与默认一致」——用户清空编辑框等于恢复默认。
 */
const rvPromptDirty = computed(() => {
  const saved = rv.value?.systemPrompt.trim() ?? "";
  const current = rvSystemPrompt.value.trim();
  if (!current) return saved !== ""; // 清空 = 想回到默认
  return current !== (saved || rv.value?.defaultSystemPrompt.trim() || "");
});

/** 编辑框填回内置默认提示词（保存后生效） */
function restoreDefaultPrompt() {
  rvSystemPrompt.value = rvDefaultPrompt.value;
}

const rvDraft = computed<Omit<ReviewConfig, "enabled">>(() => ({
  baseUrl: rvBaseUrl.value.trim().replace(/\/+$/, ""),
  model: rvModel.value.trim(),
  protocol: rvProtocol.value,
  timeoutMs: rvTimeoutMs.value ?? rv.value?.timeoutMs ?? 4000,
  maxInputBytes: rv.value?.maxInputBytes ?? 8192,
  maxTokens: rvMaxTokens.value ?? rv.value?.maxTokens ?? 120,
  failurePolicy: rvFailurePolicy.value as ReviewConfig["failurePolicy"],
  denyMode: rvDenyMode.value as ReviewConfig["denyMode"],
  reviewFiles: rv.value?.reviewFiles ?? false,
  sendServerContext: rvSendCtx.value,
  cacheTtlSecs: rv.value?.cacheTtlSecs ?? 1800,
  promptVersion: rv.value?.promptVersion ?? "v4",
  systemPrompt: rvSystemPrompt.value.trim() === rvDefaultPrompt.value.trim() ? "" : rvSystemPrompt.value.trim(),
}));

watch([rvBaseUrl, rvProtocol], () => { rvKeyInput.value = ""; }, { flush: "sync" });
watch([rvDraft, rvKeyInput], () => {
  rvDraftVersion += 1;
  rvTestResult.value = null;
}, { flush: "sync" });

const rvNeedsTest = computed(() => {
  if (!rvEnabled.value) return false;
  const saved = rv.value;
  const draft = rvDraft.value;
  return !saved?.enabled || !!rvKeyInput.value.trim() ||
    draft.baseUrl !== saved.baseUrl || draft.protocol !== saved.protocol || draft.model !== saved.model ||
    draft.systemPrompt !== saved.systemPrompt || draft.timeoutMs !== saved.timeoutMs ||
    draft.maxTokens !== saved.maxTokens || draft.sendServerContext !== saved.sendServerContext;
});
const rvSaveNeedsTest = computed(() => rvNeedsTest.value && !rvTestResult.value?.ok);

async function saveReview() {
  if (rvSaving.value || rvSaveNeedsTest.value) return;
  const enabled = rvEnabled.value;
  const saved = rv.value;
  // 关闭时使用当前已保存的配置，未完成的草稿不会影响关闭操作。
  const disabling = !enabled && saved?.enabled;
  const cfg: ReviewConfig = { ...(disabling ? saved : rvDraft.value), enabled };
  const key = disabling ? undefined : rvKeyInput.value.trim() || undefined;
  const version = rvDraftVersion;
  rvSaving.value = true;
  try {
    const info = await api.aiReviewSave(cfg, key);
    if (!disabling && version === rvDraftVersion && enabled === rvEnabled.value) fillReviewForm(info);
    else rv.value = info;
    message.success(info.enabled ? "AI 审查配置已保存并热生效" : "AI 审查已关闭");
  } catch (e) {
    message.error(String(e));
  } finally {
    rvSaving.value = false;
  }
}

async function testReview() {
  if (rvTesting.value || rvSaving.value) return;
  rvTesting.value = true;
  rvTestResult.value = null;
  const version = rvDraftVersion;
  try {
    const result = await api.aiReviewTest({ ...rvDraft.value, enabled: rvEnabled.value }, rvKeyInput.value.trim() || undefined);
    if (version === rvDraftVersion) rvTestResult.value = result;
  } catch (e) {
    if (version === rvDraftVersion) message.error(String(e));
  } finally {
    rvTesting.value = false;
  }
}

// ---------- 应用内更新 ----------
const appVersion = ref("");
const updatePromptRef = ref<{ check: (manual: boolean) => Promise<void>; checking: boolean } | null>(null);
const showToken = ref(false);

const lockOptions = [
  { label: "5 分钟", value: 5 },
  { label: "10 分钟", value: 10 },
  { label: "30 分钟", value: 30 },
  { label: "60 分钟", value: 60 },
  { label: "从不自动锁", value: 0 },
];

const groupOptions = computed(() =>
  serversStore.groups.map((g) => ({ label: g, value: g }))
);

/**
 * 高级策略是否有未保存的改动。
 *
 * 这几项（只读模式 / 速率 / 严格分组）以前没有独立的保存入口，用户打开只读开关后
 * 离开页面其实什么都没写库，重进设置又变回关闭——看起来像「只读模式没生效」。
 */
const policyDirty = computed(() => {
  const saved = guard.value;
  if (!saved) return false;
  const sameGroups =
    [...strictGroups.value].sort().join("\u0000") === [...saved.strictGroups].sort().join("\u0000");
  return (
    readonly.value !== saved.readonly ||
    ratePerMin.value !== saved.ratePerMin ||
    !sameGroups
  );
});

const modeValue = computed({
  get: () => (whitelistMode.value ? "whitelist" : "blacklist"),
  set: (v: string) => {
    whitelistMode.value = v === "whitelist";
  },
});

const modeOptions = [
  { label: "黑名单模式", value: "blacklist" },
  { label: "白名单模式", value: "whitelist" },
];

/** 把后端返回的真实规则写回表单（保存后也走这里，界面不会再显示「假状态」） */
function applyGuardInfo(info: GuardInfo, scope?: "rules" | "policy") {
  guard.value = info;
  if (scope !== "policy") {
    denyText.value = info.deny.join("\n");
    approvalText.value = info.approval.join("\n");
    whitelistMode.value = info.whitelistMode;
    whitelistText.value = info.whitelist.join("\n");
  }
  if (scope !== "rules") {
    readonly.value = info.readonly;
    ratePerMin.value = info.ratePerMin;
    strictGroups.value = [...info.strictGroups];
  }
}

async function loadGuard() {
  try {
    applyGuardInfo(await api.guardInfo());
    mcpInfo.value = await api.mcpInfo();
  } catch (e) {
    message.error(String(e));
  }
}

onMounted(async () => {
  getVersion().then((v: string) => (appVersion.value = v)).catch(() => {});
  try {
    status.value = await api.vaultStatus();
    autoLockMinutes.value = status.value.autoLockMinutes;
    keychain.value = status.value.keychainAutoUnlock;
  } catch (e) {
    message.error(String(e));
  }
  serversStore.load().catch(() => {});
  loadGuard();
  loadReview();
  loadAlertStatus();
  loadFloatEnabled();
  // 悬浮窗自己隐藏（✕ / 右键菜单）时，这里的开关要跟着变
  unlistenFloat = await listen<boolean>("float-enabled", (event) => {
    floatEnabled.value = event.payload;
  });
});

onUnmounted(() => {
  unlistenFloat?.();
});

// IntersectionObserver 挂在 DOM 就绪后（卡片 id 存在于模板）
onMounted(() => {
  sectionObserver = new IntersectionObserver(
    (entries) => {
      for (const e of entries) {
        if (e.isIntersecting) activeSection.value = e.target.id;
      }
    },
    { rootMargin: "-15% 0px -75% 0px" }
  );
  for (const s of sections) {
    const el = document.getElementById(s.id);
    if (el) sectionObserver.observe(el);
  }
});
onUnmounted(() => sectionObserver?.disconnect());

async function save() {
  saving.value = true;
  try {
    status.value = await api.vaultSetSettings(autoLockMinutes.value, keychain.value);
    message.success("安全设置已保存");
  } catch (e) {
    message.error(String(e));
  } finally {
    saving.value = false;
  }
}

async function lockNow() {
  try {
    await api.vaultLock();
    message.success("已锁定");
    status.value = await api.vaultStatus();
  } catch (e) {
    message.error(String(e));
  }
}

function parseLines(text: string): string[] {
  return text
    .split("\n")
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

async function saveRules(scope: "rules" | "policy") {
  if (!guard.value || savingRules.value) return;
  savingRules.value = true;
  try {
    const rules: GuardRules = {
      deny: parseLines(denyText.value),
      approval: parseLines(approvalText.value),
      whitelistMode: whitelistMode.value,
      whitelist: parseLines(whitelistText.value),
      readonly: readonly.value,
      ratePerMin: Math.max(0, Math.round(ratePerMin.value || 0)),
      strictGroups: strictGroups.value,
    };
    // 仅回填本次保存的卡片，保留另一张卡片的草稿。
    applyGuardInfo(await api.guardSetRules(rules, scope), scope);
    message.success(
      scope === "policy"
        ? `高级策略已保存${readonly.value ? "（只读模式已立即生效）" : ""}`
        : "安全规则已保存"
    );
  } catch (e) {
    message.error(String(e));
  } finally {
    savingRules.value = false;
  }
}

async function toggleAi(enabled: boolean) {
  try {
    guard.value = await api.mcpSetEnabled(enabled);
    message.success(enabled ? "AI 接入已开启（MCP 工具可用）" : "AI 接入已关闭（MCP 工具全部拒绝）");
  } catch (e) {
    message.error(String(e));
  }
}

async function copy(text: string, label: string) {
  try {
    await navigator.clipboard.writeText(text);
    message.success(`已复制${label}`);
  } catch {
    message.warning("复制失败，请手动选择文本复制");
  }
}
</script>

<template>
  <div class="settings-layout">
    <nav class="settings-toc" aria-label="设置目录">
      <button
        v-for="s in sections"
        :key="s.id"
        class="toc-item"
        :aria-current="activeSection === s.id ? 'location' : undefined"
        @click="jumpTo(s.id)"
      >
        {{ s.label }}
      </button>
    </nav>
    <div class="settings">
    <n-card id="sec-vault" title="保险库安全设置" size="small" style="max-width: 720px">
      <div class="row">
        <div class="label">
          <div>空闲自动锁定</div>
          <div class="desc">无任何凭据访问操作达到该时长后，保险库自动锁定并要求重新输入主密码。默认从不自动锁，由你在侧栏手动锁定</div>
        </div>
        <n-select v-model:value="autoLockMinutes" :options="lockOptions" style="width: 160px" />
      </div>
      <div class="row">
        <div class="label">
          <div>系统钥匙串自动解锁</div>
          <div class="desc">
            将数据密钥镜像存入系统钥匙串（macOS Keychain / Windows 凭据管理器），
            启动应用时免输主密码。关闭本机自动锁屏的用户不建议开启
          </div>
        </div>
        <n-switch v-model:value="keychain" />
      </div>
      <div class="row">
        <div class="label">
          <div>当前状态</div>
          <div class="desc">
            <n-tag size="small" :type="status?.unlocked ? 'success' : 'warning'" :bordered="false">
              {{ status?.unlocked ? "已解锁" : "已锁定" }}
            </n-tag>
          </div>
        </div>
        <n-button size="small" @click="lockNow">立即锁定</n-button>
      </div>
      <template #footer>
        <n-button type="primary" :loading="saving" @click="save">保存设置</n-button>
      </template>
    </n-card>

    <n-card id="sec-alerts" title="审批提醒与声音" size="small" style="max-width: 720px; margin-top: 16px">
      <p class="hint" style="margin: 0 0 6px">
        确保 AI 请求审批时你一定能听到。两条通道互为补充：
        应用内提示音在窗口内响（未处理每 30 秒重复）；
        系统通知在后台也可达（带系统音效 + 程序坞/任务栏提醒）。
      </p>
      <div class="row">
        <div class="label">
          <div>提示音（应用内）</div>
          <div class="desc">受浏览器自动播放策略约束：需要点击「启用」完成一次授权并试听；切换风格会立即播一声当前音色</div>
        </div>
        <div style="display: flex; gap: 8px; align-items: center">
          <n-tag size="small" :type="audio === 'running' ? 'success' : 'warning'" :bordered="false">
            {{ audio === "running" ? "已启用" : "未启用" }}
          </n-tag>
          <n-select
            v-model:value="chime"
            :options="chimeOptions"
            size="small"
            style="width: 170px"
            @update:value="changeChime"
          />
          <n-button size="small" @click="enableSound">{{ audio === "running" ? "试听" : "启用并试听" }}</n-button>
        </div>
      </div>
      <div class="row">
        <div class="label">
          <div>系统通知（后台可达）</div>
          <div class="desc">
            <template v-if="isMac">
              启动时会在「未授权」状态下自动申请一次系统通知权限；投递走 macOS
              UserNotifications（通知中心里能看到 ServerDesk 这个应用）。
              窗口在前台时系统会抑制横幅（这是 macOS 的行为），此时只响提示音；
              请切到其他应用后再验证横幅。
              <template v-if="notifyPerm === 'dev'">
                当前为<strong>开发模式</strong>——没有应用包身份，系统通知走回退通道，请以打包版验证。
              </template>
            </template>
            <template v-else>
              通过系统通知中心投递后台提醒；如未收到横幅，请检查系统通知权限以及专注助手/勿扰模式。
            </template>
          </div>
        </div>
        <div style="display: flex; gap: 8px; align-items: center">
          <n-tag
            size="small"
            :type="notifyPerm === 'granted' ? 'success' : notifyPerm === 'denied' ? 'error' : notifyPerm === 'prompt' ? 'warning' : 'default'"
            :bordered="false"
          >
            {{
              notifyPerm === "granted"
                ? "已授权"
                : notifyPerm === "denied"
                  ? "已拒绝"
                  : notifyPerm === "prompt"
                    ? "待授权"
                    : notifyPerm === "dev"
                      ? "开发模式"
                      : "无法确认"
            }}
          </n-tag>
          <n-button
            v-if="notifyPerm === 'prompt' || notifyPerm === 'unknown'"
            size="small"
            type="primary"
            ghost
            @click="requestPerm"
          >
            申请授权
          </n-button>
          <n-button v-else size="small" quaternary @click="loadAlertStatus">刷新状态</n-button>
        </div>
      </div>
      <div class="row">
        <div class="label">
          <div>AI 实时活动悬浮窗</div>
          <div class="desc">
            主窗口最小化或关闭后，悬浮窗继续显示最新活动。点悬浮窗左上角的时钟图标查看近期调用的命令和路径，点红色审批角标进入审批中心。
            关掉这个开关后悬浮窗隐藏，且下次启动不再自动出现（托盘菜单里也能开关）。
          </div>
        </div>
        <n-switch :value="floatEnabled" @update:value="toggleFloat" />
      </div>
      <div class="row">
        <div class="label">
          <div>验证提醒通道</div>
          <div class="desc">
            「试听系统音」直接播放 OS 提示音（不经过 WebView 音频上下文，可用来排除浏览器自动播放策略）；
            「发送测试通知」走正式投递路径并把系统的报错带回来。
            <template v-if="isMac">
              窗口在前台时 macOS 不会给应用显示横幅（没有实现通知 delegate 的应用会被直接丢弃，这是系统规则），
              所以前台点击会<strong>延迟 5 秒投递</strong>——请在这 5 秒内切到别的应用（或桌面）看右上角
            </template>
            <template v-else>
              点击后请留意屏幕通知横幅。
            </template>
          </div>
        </div>
        <div style="display: flex; gap: 8px; align-items: center">
          <n-button size="small" @click="playSystemSound">试听系统音</n-button>
          <n-button size="small" :loading="testingNotify" @click="testNotification">
            发送测试通知
          </n-button>
        </div>
      </div>
      <div
        v-if="notifyTestInfo"
        class="test-result"
        :class="notifyTestInfo.ok ? 'ok' : 'bad'"
        style="margin: 0 0 6px"
      >
        {{ notifyTestInfo.ok ? "✓ " : "✗ " }}{{ notifyTestInfo.text }}
      </div>
    </n-card>

    <n-card id="sec-mcp" title="AI 安全管线（MCP 接入）" size="small" style="max-width: 720px; margin-top: 16px">
      <div class="row">
        <div class="label">
          <div>允许 AI 通过 MCP 操作服务器</div>
          <div class="desc">
            关闭后 sidecar 的所有工具调用直接拒绝。每台服务器还可单独设置「允许 AI」开关；
            AI 命令经泄露防护 → 模式判定 → 黑名单/白名单 → 人工审批多层管线，全程审计
          </div>
        </div>
        <n-switch :value="guard?.aiEnabled ?? false" @update:value="toggleAi" />
      </div>
      <div class="row">
        <div class="label">
          <div>MCP 客户端配置</div>
          <div class="desc">
            将以下配置加入 Claude Desktop / Cursor 的 MCP 设置；token 每次启动应用后自动更新，无需改配置
          </div>
        </div>
        <n-button size="small" @click="copy(mcpInfo?.configJson ?? '', '配置 JSON')">复制配置</n-button>
      </div>
      <pre class="pre">{{ mcpInfo?.configJson ?? "（应用启动后生成）" }}</pre>
    </n-card>

    <n-card id="sec-policy" size="small" style="max-width: 720px; margin-top: 16px">
      <template #header>
        <div style="display: flex; align-items: center; gap: 8px">
          AI 高级策略
          <n-tag v-if="policyDirty" size="tiny" type="warning" :bordered="false">有未保存的改动</n-tag>
          <n-tag v-else-if="readonly" size="tiny" type="success" :bordered="false">只读模式已生效</n-tag>
        </div>
      </template>
      <div class="row">
        <div class="label">
          <div>只读模式</div>
          <div class="desc">
            开启后 AI 的一切写入操作被硬拒绝：文件写入/追加/上传/回滚全拒，
            命令按**子命令**逐段检查，含 rm/cp/ln/chmod/systemctl restart 等写入特征即拒（无审批逃生口）；
            写到 /dev/null 的重定向不算写入，命令替换（$( )、反引号）在受限模式下直接拒。适合临时排查场景。
            <strong>改动要点本卡片底部的「保存高级策略」才会落库生效</strong>（重启应用后依然保留）
          </div>
        </div>
        <n-switch v-model:value="readonly" />
      </div>
      <div class="row">
        <div class="label">
          <div>AI 调用速率限制</div>
          <div class="desc">每分钟最多允许的 AI 工具调用次数，防止 Agent 失控循环。设为 0 表示不限</div>
        </div>
        <n-input-number v-model:value="ratePerMin" :min="0" :max="600" style="width: 130px">
          <template #suffix>次/分</template>
        </n-input-number>
      </div>
      <div class="row">
        <div class="label">
          <div>严格分组（全部审批）</div>
          <div class="desc">这些分组的服务器上，AI 的所有命令（包括只读命令与观测五件套）都需要人工批准</div>
        </div>
        <n-select
          v-model:value="strictGroups"
          :options="groupOptions"
          multiple
          clearable
          placeholder="选择分组"
          style="width: 240px"
        />
      </div>
      <template #footer>
        <div style="display: flex; align-items: center; gap: 10px">
          <n-button type="primary" :loading="savingRules" :disabled="!guard" @click="saveRules('policy')">
            保存高级策略
          </n-button>
          <span class="hint" style="margin: 0">只读模式 / 速率限制 / 严格分组三项都随这里保存</span>
        </div>
      </template>
    </n-card>

    <n-card id="sec-review" title="AI 智能审查（实验性）" size="small" style="max-width: 720px; margin-top: 16px">
      <p class="hint" style="margin: 0 0 6px">
        启用后，AI 的每条命令在静态规则判定之后，会再交给一个你配置的模型做语义安全审查；
        结论只会让判定更严格。所选服务会收到系统提示词、工具、静态判定和待审命令。
        服务器上下文默认关闭。使用本机模型可将这些信息留在本机。
      </p>
      <div class="row">
        <div class="label">
          <div>启用 AI 审查</div>
          <div class="desc">当前{{ rv?.enabled ? "已启用" : "已关闭" }}，保存后应用开关变更。</div>
        </div>
        <n-switch v-model:value="rvEnabled" />
      </div>
      <div class="row">
        <div class="label">
          <div>供应商预设</div>
          <div class="desc">只做默认值填充，以下字段仍可手改</div>
        </div>
        <n-select :options="presetOptions" style="width: 220px" @update:value="applyPreset" />
      </div>
      <div class="row">
        <div class="label">
          <div>协议</div>
          <div class="desc">决定请求格式与端点拼接；预设「Anthropic Claude」会自动选中</div>
        </div>
        <n-select v-model:value="rvProtocol" :options="protocolOptions" style="width: 340px" />
      </div>
      <div class="row">
        <div class="label">
          <div>BaseUrl</div>
          <div class="desc">
            服务根地址，按协议拼接端点：OpenAI → {base}/chat/completions；Anthropic → {base}/v1/messages。本机服务可用 http://127.0.0.1
          </div>
        </div>
        <n-input
          v-model:value="rvBaseUrl"
          :placeholder="rvProtocol === 'anthropic' ? 'https://api.anthropic.com' : 'https://api.deepseek.com/v1'"
          style="width: 340px"
        />
      </div>
      <div class="row">
        <div class="label">
          <div>API Key</div>
          <div class="desc">
            已保存：{{ rv?.keyMask || "未配置" }}。远端服务必填，本机回环可留空。
            切换地址或协议后，请按新服务要求填写 Key。
          </div>
        </div>
        <n-input
          v-model:value="rvKeyInput"
          type="password"
          show-password-on="click"
          placeholder="sk-…"
          style="width: 340px"
        />
      </div>
      <div class="row">
        <div class="label">
          <div>模型名称</div>
          <div class="desc">需兼容所选协议（OpenAI chat/completions 或 Anthropic messages）</div>
        </div>
        <n-input v-model:value="rvModel" placeholder="openbmb/minicpm5-2b:latest" style="width: 340px" />
      </div>
      <div class="row">
        <div class="label">
          <div>审查超时</div>
          <div class="desc">单次审查最长等待；超时按「失败策略」处理。推理型模型建议 8000ms 以上</div>
        </div>
        <n-input-number v-model:value="rvTimeoutMs" :min="1000" :max="15000" :step="500" style="width: 170px">
          <template #suffix>ms</template>
        </n-input-number>
      </div>
      <div class="row">
        <div class="label">
          <div>输出 token 预算</div>
          <div class="desc">推理模型（DeepSeek-R1、MiniCPM 等）建议 ≥512；过小会截断思维链导致审查失败</div>
        </div>
        <n-input-number v-model:value="rvMaxTokens" :min="64" :max="4096" :step="64" style="width: 170px" />
      </div>
      <div class="row">
        <div class="label">
          <div>审查失败时（超时 / 网络 / 解析）</div>
          <div class="desc">此设置处理静态规则放行后的失败。连续失败 3 次后暂停调用模型 60 秒。</div>
        </div>
        <n-select v-model:value="rvFailurePolicy" :options="failurePolicyOptions" style="width: 220px" />
      </div>
      <div class="row">
        <div class="label">
          <div>AI 判「拒绝」时</div>
          <div class="desc">「直接拒绝」只适用于静态规则原本放行的命令。静态规则要求审批时，模型异步补充意见。</div>
        </div>
        <n-select v-model:value="rvDenyMode" :options="denyModeOptions" style="width: 220px" />
      </div>
      <div class="row">
        <div class="label">
          <div>发送服务器分组 / 名称</div>
          <div class="desc">默认关闭（不向模型发送主机名等资产信息）；开启可提升分组场景下的判定质量</div>
        </div>
        <n-switch v-model:value="rvSendCtx" />
      </div>
      <div class="row rv-prompt-row">
        <div class="label">
          <div>系统提示词（可自定义）</div>
          <div class="desc">
            告诉模型如何判定命令风险的角色设定与标准。当前内容即生效内容：
            与内置默认一致时按默认处理（后续版本升级默认会自动跟随），改动后按你写的判定。
            提示词随请求发送给所选服务，请勿填写凭据或其他敏感信息。
          </div>
        </div>
        <n-button size="small" :disabled="!rvPromptDirty" @click="restoreDefaultPrompt">恢复默认</n-button>
      </div>
      <textarea
        v-model="rvSystemPrompt"
        class="rules-input rv-prompt-input"
        rows="14"
        spellcheck="false"
        aria-label="AI 审查系统提示词"
      />
      <p v-if="rvPromptDirty" class="hint" style="margin: 6px 0 0">
        提示词有未保存的改动，点下方「保存 AI 审查配置」后生效；保存会清空旧的审查结论缓存
      </p>
      <div class="row">
        <div class="label">
          <div>试审当前配置</div>
          <div class="desc">用固定只读样本 uptime 验证判定。审查关闭时也可以试审。</div>
        </div>
        <n-button size="small" :loading="rvTesting" :disabled="rvSaving || !rv || !rvDraft.baseUrl || !rvDraft.model" @click="testReview">试审</n-button>
      </div>
      <div v-if="rvTestResult" class="test-result" :class="rvTestResult.ok ? 'ok' : 'bad'">
        <div>{{ rvTestResult.responseReceived ? "已收到模型输出" : "未取得模型输出" }} · {{ rvTestResult.latencyMs }} ms</div>
        <div>模型判定 {{ verdictLabels[rvTestResult.aiVerdict] }} · 最终判定 {{ verdictLabels[rvTestResult.finalVerdict] }}</div>
        <div v-if="rvTestResult.model">{{ rvTestResult.model }}</div>
        <div v-if="rvTestResult.error">{{ rvTestResult.error }}</div>
        <div v-if="rvTestResult.reason && rvTestResult.reason !== rvTestResult.error">{{ rvTestResult.reason }}</div>
      </div>
      <template #footer>
        <n-button type="primary" :loading="rvSaving" :disabled="!rv || rvSaveNeedsTest" @click="saveReview">保存 AI 审查配置</n-button>
        <span v-if="rvSaveNeedsTest" class="hint rv-save-hint">当前配置试审通过后可保存启用</span>
      </template>
      <div class="rv-recent-title">
        <span>最近审查记录</span>
        <n-button size="tiny" :loading="rvRecentLoading" @click="refreshReviewRecords">刷新</n-button>
      </div>
      <n-empty v-if="!rvRecentLoading && !rvRecent.length" size="small" description="暂无审查记录" />
      <div v-for="e in rvRecent" :key="e.id" class="rv-recent-item">
        <div class="rv-record-row">
          <time :datetime="e.ts">{{ new Date(e.ts).toLocaleString() }}</time>
          <span class="rv-tool">{{ e.tool }}</span>
          <span v-if="e.model">{{ e.model }}</span>
          <span>{{ e.latencyMs }} ms{{ e.cached ? "（缓存）" : "" }}</span>
        </div>
        <div class="rv-record-row">
          <n-tag size="small" :type="verdictTagType(e.staticVerdict)" :bordered="false">静态 {{ verdictLabels[e.staticVerdict] }}</n-tag>
          <n-tag size="small" :type="verdictTagType(e.aiVerdict)" :bordered="false">AI {{ verdictLabels[e.aiVerdict] }}</n-tag>
          <n-tag size="small" :type="verdictTagType(e.finalVerdict)" :bordered="false">最终 {{ verdictLabels[e.finalVerdict] }}</n-tag>
        </div>
        <div v-if="e.commandDigest" class="rv-tool">{{ e.commandDigest }}</div>
        <div v-if="e.reason" class="rv-reason">{{ e.reason }}</div>
      </div>
    </n-card>

    <n-card id="sec-rules" title="命令安全规则（可自定义）" size="small" style="max-width: 720px; margin-top: 16px">
      <div class="row" style="margin-bottom: 10px">
        <div class="label">
          <div>判定模式</div>
          <div class="desc">
            黑名单：默认——除黑名单/审批名单外都放行。
            白名单：只放行命中白名单的子命令，其余直接拒（生产环境推荐）。
            复合命令（;、&&、||、|）逐段匹配，任何一段未命中即整体拒绝；
            观测五件套这类应用内置的只读模板不套用白名单
          </div>
        </div>
        <n-select v-model:value="modeValue" :options="modeOptions" style="width: 160px" />
      </div>
      <div v-if="whitelistMode" class="row" style="margin-bottom: 10px">
        <div class="label">
          <div>白名单条目</div>
          <div class="desc">子命令命中任意一条即放行（子串匹配，每行一条）</div>
        </div>
      </div>
      <textarea
        v-if="whitelistMode"
        v-model="whitelistText"
        class="rules-input resize-none"
        rows="4"
        spellcheck="false"
        aria-label="白名单条目"
        placeholder="uptime&#10;df -h&#10;free"
        style="margin-bottom: 14px"
      />
      <div class="rules-grid">
        <div>
          <div class="rule-title">
            <n-tag size="small" type="error" :bordered="false">硬拦截</n-tag>
            命中即拒绝，不执行、不审批（每行一条，子串匹配）
          </div>
          <textarea v-model="denyText" aria-label="硬拦截条目" class="rules-input resize-none" rows="10" spellcheck="false" />
        </div>
        <div>
          <div class="rule-title">
            <n-tag size="small" type="warning" :bordered="false">需审批</n-tag>
            AI 提交后需在「审批中心」人工批准（120 秒超时自动拒绝）
          </div>
          <textarea v-model="approvalText" aria-label="需审批条目" class="rules-input resize-none" rows="10" spellcheck="false" />
        </div>
      </div>
      <p class="hint">
        凭据泄露防护（env / printenv / 私钥文件 / .pem / /etc/shadow 等）为内置固定规则，不开放编辑且优先级最高。
      </p>
      <template #footer>
        <n-button type="primary" :loading="savingRules" :disabled="!guard" @click="saveRules('rules')">
          保存安全规则
        </n-button>
      </template>
    </n-card>
    <n-card id="sec-update" title="应用更新" size="small" style="max-width: 720px; margin-top: 16px">
      <div style="display: flex; gap: 10px; align-items: center">
        <span style="font-size: 13px">当前版本</span>
        <span style="font-family: ui-monospace, Menlo, monospace; font-size: 12.5px">
          v{{ appVersion || "…" }}
        </span>
        <n-button
          size="small"
          :loading="updatePromptRef?.checking"
          @click="updatePromptRef?.check(true)"
        >
          检查更新
        </n-button>
      </div>
      <p class="hint" style="margin: 8px 0 0">
        启动时和之后每 6 小时会自动检查一次（「下次再说」后同一版本 24 小时内不再弹）；
        发现新版本会弹窗提示，确认后自动下载安装并重启。更新包经数字签名校验，
        Linux 的 deb/rpm 安装不支持应用内更新（AppImage 支持）。
      </p>
      <!-- 启动检查由 App.vue 的全局实例负责；这里再自动检查会变成「每次进设置都查一遍」 -->
      <UpdatePrompt ref="updatePromptRef" :auto-check="false" />
    </n-card>
    </div>
  </div>
</template>

<style scoped>
/* 左侧设置目录：sticky 跟随滚动，点击平滑跳转到对应卡片 */
.settings-layout {
  display: flex;
  gap: 18px;
  align-items: flex-start;
}
.settings { min-width: 0; flex: 1; }
.settings-toc {
  position: sticky;
  top: 12px;
  width: 150px;
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.toc-item {
  padding: 7px 10px;
  border: 0;
  border-radius: var(--radius-control);
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  color: var(--muted);
  background: transparent;
  transition: background var(--motion-fast), color var(--motion-fast);
}
.toc-item:hover {
  background: var(--surface);
  color: var(--text);
}
.toc-item[aria-current="location"] {
  background: var(--surface);
  color: var(--accent);
  font-weight: 600;
}
.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 10px 0;
}
.row + .row {
  border-top: 1px dashed rgba(255, 255, 255, 0.08);
}
.label > div:first-child {
  font-weight: 600;
}
.desc {
  font-size: 12px;
  opacity: 0.6;
  margin-top: 4px;
  max-width: 480px;
  line-height: 1.6;
}
.pre {
  background: rgba(255, 255, 255, 0.04);
  border-radius: 6px;
  padding: 10px 12px;
  font-size: 12px;
  line-height: 1.6;
  white-space: pre-wrap;
  word-break: break-all;
  margin: 8px 0;
}
.rules-grid {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 14px;
}
.rule-title {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
  margin-bottom: 8px;
}
.rules-input {
  width: 100%;
  background: rgba(255, 255, 255, 0.04);
  color: inherit;
  border: 1px solid rgba(255, 255, 255, 0.12);
  border-radius: 6px;
  padding: 10px;
  font-size: 12px;
  line-height: 1.7;
  font-family: ui-monospace, Menlo, monospace;
}
.resize-none { resize: none; }
.test-result {
  margin-top: 4px;
  font-size: 12px;
  line-height: 1.6;
  padding: 8px 10px;
  border-radius: 6px;
  word-break: break-all;
}
.test-result.ok {
  color: #63e2b7;
  background: rgba(99, 226, 183, 0.08);
}
.test-result.bad {
  color: #e88080;
  background: rgba(232, 128, 128, 0.08);
}
.rv-recent-title {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-top: 16px;
  font-weight: 600;
  font-size: 13px;
}
/* 提示词行：说明文字很长，按钮顶部对齐而不是垂直居中 */
.rv-prompt-row { align-items: flex-start; }
.rv-prompt-row .n-button { margin-top: 2px; flex-shrink: 0; }
.rv-prompt-input { margin-top: 2px; }
.rv-recent-item {
  display: grid;
  gap: 4px;
  padding: 9px 0;
  border-bottom: 1px dashed rgba(255, 255, 255, 0.1);
  font-size: 12px;
  overflow-wrap: anywhere;
}
.rv-record-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px 10px;
}
.rv-tool {
  font-family: ui-monospace, Menlo, monospace;
  opacity: 0.7;
}
.rv-reason {
  opacity: 0.85;
}
.rv-save-hint {
  margin-inline-start: 8px;
}
</style>
