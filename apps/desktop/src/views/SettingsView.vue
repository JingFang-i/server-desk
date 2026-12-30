<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import FloatSettings from "../components/FloatSettings.vue";
import ChangePassword from "../components/ChangePassword.vue";
import {
  NAlert,
  NButton,
  NCard,
  NIcon,
  NInput,
  NInputNumber,
  NModal,
  NSelect,
  NSwitch,
  NTag,
  useMessage,
} from "naive-ui";
import {
  CodeSlashOutline, GitNetworkOutline, LockClosedOutline, NotificationsOutline,
  OptionsOutline, RefreshCircleOutline, ShieldCheckmarkOutline,
} from "@vicons/ionicons5";
import { getVersion } from "@tauri-apps/api/app";
import ReviewBudget from "../components/ReviewBudget.vue";
import ReviewHealth from "../components/ReviewHealth.vue";
import { reviewDefaults } from "../api/review";
import ReviewDebugger from "../components/ReviewDebugger.vue";
import SettingHelp from "../components/SettingHelp.vue";
import UpdatePrompt from "../components/UpdatePrompt.vue";
import { api, type GuardInfo, type GuardRules, type McpInfo, type ReviewConfig, type ReviewInfo, type ReviewProtocol, type VaultStatus } from "../api";
import { alertChime, chimeBusy } from "../alert";
import AlertSoundSettings from "../components/AlertSoundSettings.vue";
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
  { id: "sec-alerts", label: "提醒与声音" },
  { id: "sec-float", label: "鹈鹕显示" },
  { id: "sec-mcp", label: "MCP 接入" },
  { id: "sec-policy", label: "AI 高级策略" },
  { id: "sec-review", label: "AI 智能审查" },
  { id: "sec-rules", label: "命令安全规则" },
  { id: "sec-update", label: "应用更新" },
];
const activeSection = ref("sec-vault");
const settingsLayout = ref<HTMLElement | null>(null);
let endTarget: HTMLElement | null = null;

/** 点击目录：平滑滚动到对应卡片 */
function jumpTo(id: string) {
  const target = document.getElementById(id);
  if (!target) return;
  endTarget = target;
  activeSection.value = id;
  const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  target.scrollIntoView({ behavior: reduceMotion ? "auto" : "smooth", block: "start" });
}

// ---------- 提醒与声音 ----------
const notifyPerm = notifyPermissionState;

async function loadAlertStatus() {
  await notifyPermission();
}

async function requestPerm() {
  const status = await notifyPermission(true);
  if (status === "granted") message.success("系统通知已授权");
  else if (status === "denied")
    message.warning("授权被拒绝：请到系统设置 → 通知 → ServerDesk 手动允许");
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
const rvClearKey = ref(false);
const rvTimeoutMs = ref(reviewDefaults.timeoutMs);
const rvMaxTokens = ref(reviewDefaults.maxTokens);
const rvRetryTruncated = ref(reviewDefaults.retryTruncated);
const rvFailurePolicy = ref("escalate");
const rvDenyMode = ref("escalate");
const rvSendCtx = ref(false);
const rvSystemPrompt = ref("");
const rvDefaultPrompt = ref("");
const rvDangerOnlyPrompt = ref("");
const rvLoading = ref(true);
const rvSaving = ref(false);
const debuggerOpen = ref(false);
const draftValidated = ref(false);
let rvDraftVersion = 0;

// 确认仅属于当次草稿。重新启用 AI 时，先恢复保守审批模式。
const rvLowRiskChoice = ref<"manual" | "acknowledged">();
const rvLowRiskConfirming = ref(false);
const rvDangerOnlyChoice = ref<"off" | "acknowledged">();
const rvDangerOnlyConfirming = ref(false);
const rvSavedLowRiskManual = computed(() => rv.value?.lowRiskManualApproval !== false);
const rvSavedDangerOnly = computed(() => rv.value?.approvalThreshold === "dangerous_only");
const rvDangerOnly = computed(() => rvEnabled.value && (rvDangerOnlyChoice.value
  ? rvDangerOnlyChoice.value === "acknowledged"
  : rvSavedDangerOnly.value && !!rv.value?.enabled));
const rvLowRiskManual = computed(() => !rvEnabled.value || (!rvDangerOnly.value && (rvLowRiskChoice.value
  ? rvLowRiskChoice.value === "manual"
  : rvSavedLowRiskManual.value || !rv.value?.enabled)));
const rvCanChangeLowRisk = computed(() => !!rv.value && rvEnabled.value && !rvDangerOnly.value &&
  !rv.value.keyUnreadable && !rvLoading.value && !rvSaving.value);
const rvCanChangeDangerOnly = computed(() => !!rv.value && rvEnabled.value && !rv.value.keyUnreadable &&
  !rvLoading.value && !rvSaving.value);
const rvActiveDefaultPrompt = computed(() =>
  rvDangerOnly.value && rvDangerOnlyPrompt.value ? rvDangerOnlyPrompt.value : rvDefaultPrompt.value,
);

watch(rvEnabled, () => {
  rvLowRiskConfirming.value = false;
  rvLowRiskChoice.value = undefined;
  rvDangerOnlyConfirming.value = false;
  rvDangerOnlyChoice.value = undefined;
}, { flush: "sync" });

function changeLowRisk(manual: boolean) {
  if (!rvCanChangeLowRisk.value) return;
  if (manual) rvLowRiskChoice.value = "manual";
  else rvLowRiskConfirming.value = true;
}

function acknowledgeLowRisk() {
  if (!rvLowRiskConfirming.value || !rvCanChangeLowRisk.value) return;
  rvLowRiskChoice.value = "acknowledged";
  rvLowRiskConfirming.value = false;
}

function syncPromptForThreshold(beforeDefault: string, afterDefault: string) {
  const cur = rvSystemPrompt.value.trim();
  if (!cur || cur === beforeDefault.trim()) {
    rvSystemPrompt.value = afterDefault;
  }
}

function changeDangerOnly(enabled: boolean) {
  if (!rvCanChangeDangerOnly.value) return;
  if (!enabled) {
    const prevDef = rvActiveDefaultPrompt.value;
    rvDangerOnlyChoice.value = "off";
    syncPromptForThreshold(prevDef, rvDefaultPrompt.value);
  } else {
    rvDangerOnlyConfirming.value = true;
  }
}

function acknowledgeDangerOnly() {
  if (!rvDangerOnlyConfirming.value || !rvCanChangeDangerOnly.value) return;
  const prevDef = rvActiveDefaultPrompt.value;
  rvDangerOnlyChoice.value = "acknowledged";
  rvDangerOnlyConfirming.value = false;
  syncPromptForThreshold(prevDef, rvDangerOnlyPrompt.value || rvDefaultPrompt.value);
}

const providerPresets: {
  label: string; baseUrl: string; model: string; protocol?: ReviewProtocol;
}[] = [
  { label: "本地 Ollama（零出网）", baseUrl: "http://127.0.0.1:11434/v1", model: "openbmb/minicpm5-2b:latest" },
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
}

const keyFailureMessages = {
  allow: "审查失败策略为按静态规则放行。",
  escalate: "需审查的命令将转人工审批。",
  block: "需审查的命令将被拒绝。",
};
const failurePolicyOptions = [
  { label: "转人工审批（推荐）", value: "escalate" },
  { label: "按静态规则放行", value: "allow" },
  { label: "直接拒绝", value: "block" },
];
const denyModeOptions = [
  { label: "转人工审批（推荐）", value: "escalate" },
  { label: "直接拒绝", value: "reject" },
];

function fillReviewForm(info: ReviewInfo) {
  rv.value = info;
  rvEnabled.value = info.enabled;
  rvProtocol.value = info.protocol;
  rvBaseUrl.value = info.baseUrl;
  rvModel.value = info.model;
  rvTimeoutMs.value = info.timeoutMs;
  rvMaxTokens.value = info.maxTokens;
  rvRetryTruncated.value = info.retryTruncated;
  rvFailurePolicy.value = info.failurePolicy;
  rvDenyMode.value = info.denyMode;
  rvSendCtx.value = info.sendServerContext;
  rvDefaultPrompt.value = info.defaultSystemPrompt;
  rvDangerOnlyPrompt.value = info.dangerOnlySystemPrompt ?? "";
  const activeDef = info.approvalThreshold === "dangerous_only" && info.dangerOnlySystemPrompt
    ? info.dangerOnlySystemPrompt
    : info.defaultSystemPrompt;
  rvSystemPrompt.value = info.systemPrompt.trim() || activeDef;
  rvKeyInput.value = "";
  rvClearKey.value = false;
}

async function loadReview() {
  rvLoading.value = true;
  try {
    fillReviewForm(await api.aiReviewInfo());
  } catch (e) {
    message.error(String(e));
  } finally {
    rvLoading.value = false;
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
  return current !== (saved || rvActiveDefaultPrompt.value.trim() || "");
});

/** 编辑框填回当前模式的内置默认提示词（保存后生效） */
function restoreDefaultPrompt() {
  rvSystemPrompt.value = rvActiveDefaultPrompt.value;
}

const rvDraft = computed<Omit<ReviewConfig, "enabled">>(() => ({
  baseUrl: rvBaseUrl.value.trim().replace(/\/+$/, ""),
  model: rvModel.value.trim(),
  protocol: rvProtocol.value,
  timeoutMs: rvTimeoutMs.value ?? rv.value?.timeoutMs ?? reviewDefaults.timeoutMs,
  maxInputBytes: rv.value?.maxInputBytes ?? 8192,
  maxTokens: rvMaxTokens.value ?? rv.value?.maxTokens ?? reviewDefaults.maxTokens,
  retryTruncated: rvRetryTruncated.value,
  failurePolicy: rvFailurePolicy.value as ReviewConfig["failurePolicy"],
  denyMode: rvDenyMode.value as ReviewConfig["denyMode"],
  lowRiskManualApproval: rvLowRiskManual.value,
  approvalThreshold: rvDangerOnly.value
    ? "dangerous_only"
    : rvLowRiskManual.value ? "manual_all" : "low_risk_query",
  reviewFiles: rv.value?.reviewFiles ?? false,
  sendServerContext: rvSendCtx.value,
  cacheTtlSecs: rv.value?.cacheTtlSecs ?? 1800,
  promptVersion: rv.value?.promptVersion ?? "v6",
  systemPrompt: [rvDefaultPrompt.value.trim(), rvDangerOnlyPrompt.value.trim()]
    .filter(Boolean).includes(rvSystemPrompt.value.trim()) ? "" : rvSystemPrompt.value.trim(),
}));

watch([rvBaseUrl, rvProtocol], () => {
  rvKeyInput.value = "";
  rvClearKey.value = false;
}, { flush: "sync" });
watch([rvDraft, rvKeyInput, rvClearKey], () => {
  rvDraftVersion += 1;
  draftValidated.value = false;
}, { flush: "sync" });

const rvNeedsTest = computed(() => {
  if (!rvEnabled.value) return false;
  const saved = rv.value;
  const draft = rvDraft.value;
  return !saved?.enabled || !!rvKeyInput.value.trim() || rvClearKey.value ||
    draft.baseUrl !== saved.baseUrl || draft.protocol !== saved.protocol || draft.model !== saved.model ||
    draft.systemPrompt !== saved.systemPrompt || draft.timeoutMs !== saved.timeoutMs ||
    draft.maxTokens !== saved.maxTokens || draft.retryTruncated !== saved.retryTruncated ||
    draft.sendServerContext !== saved.sendServerContext;
});
const rvSaveNeedsTest = computed(() => !rv.value?.keyUnreadable && rvNeedsTest.value && !draftValidated.value);
const rvCanSave = computed(() => {
  const info = rv.value;
  if (!info || rvSaving.value || rvLowRiskConfirming.value || rvDangerOnlyConfirming.value) return false;
  if (info.keyUnreadable) return !rvEnabled.value && (info.enabled || rvClearKey.value);
  return !rvSaveNeedsTest.value;
});

async function saveReview() {
  const saved = rv.value;
  if (!saved || !rvCanSave.value) return;
  const enabled = rvEnabled.value;
  // 关闭与修复分别操作后端的存量配置，不能把前端被隐藏的地址和提示词写回。
  const savedAction = !enabled && saved.enabled ? "disable" : saved.keyUnreadable ? "clearUnreadable" : undefined;
  const cfg: ReviewConfig = { ...(savedAction ? saved : rvDraft.value), enabled };
  const key = savedAction ? undefined : rvKeyInput.value.trim() || undefined;
  const clear = savedAction !== "disable" && rvClearKey.value;
  const acknowledged = !savedAction && rvLowRiskChoice.value === "acknowledged";
  const dangerAck = !savedAction && rvDangerOnlyChoice.value === "acknowledged";
  const version = rvDraftVersion;
  rvSaving.value = true;
  try {
    const info = await api.aiReviewSave(cfg, key, clear, savedAction, acknowledged, dangerAck);
    if (saved.keyUnreadable || info.keyUnreadable || (!savedAction && version === rvDraftVersion)) {
      fillReviewForm(info);
    } else {
      // 后续编辑保留为草稿。已完成的密钥操作单独复位，避免清除开关消失后输入框仍被禁用。
      if (!info.hasKey) rvClearKey.value = false;
      if (key && rvKeyInput.value.trim() === key &&
          cfg.baseUrl === rvDraft.value.baseUrl && cfg.protocol === rvDraft.value.protocol) {
        rvKeyInput.value = "";
      }
      rv.value = info;
    }
    if (savedAction === "clearUnreadable") message.success("已清除无法读取的审查密钥，请核对配置后重新验证");
    else if (savedAction === "disable") message.success("已关闭 AI 审查，原有配置和密钥已保留");
    else message.success(info.enabled ? "AI 审查配置已保存并热生效" : "已保存配置，AI 审查保持关闭");
  } catch (e) {
    message.error(String(e));
  } finally {
    // 保存失败时显示实际策略。不得在下次保存其他字段时沿用旧确认。
    rvLowRiskChoice.value = undefined;
    rvDangerOnlyChoice.value = undefined;
    rvSaving.value = false;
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
});

// 靠近底部的几张卡片可能无法滚到顶端，滚动结束时优先保留用户点击的可见项。
let stopFollowing: (() => void) | undefined;
onMounted(() => {
  const viewport = settingsLayout.value?.parentElement;
  if (!viewport) return;
  const cards = sections.map(({ id }) => document.getElementById(id));
  let previous = viewport.scrollTop;
  const followScroll = () => {
    const top = viewport.getBoundingClientRect().top;
    if (viewport.scrollTop < previous) endTarget = null;
    previous = viewport.scrollTop;
    if (viewport.scrollHeight - viewport.clientHeight - previous <= 1) {
      activeSection.value = endTarget && endTarget.getBoundingClientRect().top >= top
        ? endTarget.id : sections[sections.length - 1].id;
      return;
    }
    const current = cards.find(card => card && card.getBoundingClientRect().bottom > top + 32);
    if (current) activeSection.value = current.id;
  };
  viewport.addEventListener("scroll", followScroll, { passive: true });
  stopFollowing = () => viewport.removeEventListener("scroll", followScroll);
});
onUnmounted(() => stopFollowing?.());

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

async function saveRules(scope: "rules" | "policy" | "repair") {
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
    applyGuardInfo(await api.guardSetRules(rules, scope), scope === "repair" ? undefined : scope);
    message.success(
      scope === "policy"
        ? `高级策略已保存${readonly.value ? "（只读模式已立即生效）" : ""}`
        : scope === "repair" ? "安全配置已修复，可手动开启 MCP" : "安全规则已保存"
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
  <div ref="settingsLayout" class="settings-layout">
    <nav class="settings-toc" aria-label="设置目录">
      <button
        v-for="s in sections"
        :key="s.id"
        class="toc-item"
        :aria-controls="s.id"
        :aria-current="activeSection === s.id ? 'location' : undefined"
        @click="jumpTo(s.id)"
      >
        {{ s.label }}
      </button>
    </nav>
    <div class="settings">
    <n-card id="sec-vault" size="small">
      <template #header>
        <h2 class="section-title"><n-icon :component="LockClosedOutline" aria-hidden="true" />保险库安全设置</h2>
      </template>
      <div class="row">
        <div class="label">
          <div class="field-title">
            空闲自动锁定
            <SettingHelp label="空闲自动锁定">
              无任何凭据访问操作达到该时长后，保险库自动锁定并要求重新输入主密码。默认从不自动锁，由你在侧栏手动锁定
            </SettingHelp>
          </div>
        </div>
        <n-select v-model:value="autoLockMinutes" :options="lockOptions" aria-label="空闲自动锁定" style="width: 160px" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            系统钥匙串自动解锁
            <SettingHelp label="系统钥匙串自动解锁">
              将数据密钥镜像存入系统钥匙串（macOS Keychain / Windows 凭据管理器），
              启动应用时免输主密码。关闭本机自动锁屏的用户不建议开启
            </SettingHelp>
          </div>
        </div>
        <n-switch v-model:value="keychain" aria-label="系统钥匙串自动解锁" />
      </div>
      <div class="row">
        <div class="controls">
          当前状态
          <n-tag size="small" :type="status?.unlocked ? 'success' : 'warning'" :bordered="false">
            {{ status?.unlocked ? "已解锁" : "已锁定" }}
          </n-tag>
        </div>
        <div class="controls">
          <ChangePassword v-if="status?.unlocked" />
          <n-button size="small" @click="lockNow">立即锁定</n-button>
        </div>
      </div>
      <template #footer>
        <n-button type="primary" :loading="saving" @click="save">保存设置</n-button>
      </template>
    </n-card>

    <n-card id="sec-alerts" size="small">
      <template #header>
        <h2 class="section-title">
          <n-icon :component="NotificationsOutline" aria-hidden="true" />
          提醒与声音
          <SettingHelp label="提醒与声音">
            切换音效会立即保存并试听。系统通知横幅保持静音，前台和后台都由应用播放所选音效。
          </SettingHelp>
        </h2>
      </template>
      <AlertSoundSettings />
      <div class="row">
        <div class="label">
          <div class="field-title">
            系统通知横幅
            <SettingHelp label="系统通知横幅">
              <template v-if="isMac">
              ServerDesk 在前台时显示应用内提醒。切到其他应用后，可在 macOS 通知中心查看通知。
              <template v-if="notifyPerm === 'dev'">
              当前为开发模式，请使用安装版验证通知。
              </template>
              </template>
              <template v-else>
              如果没有看到横幅，请检查系统通知权限和勿扰模式。
              </template>
            </SettingHelp>
          </div>
        </div>
        <div class="controls">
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
            v-if="isMac && (notifyPerm === 'prompt' || notifyPerm === 'unknown')"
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
          <div class="field-title">
            验证提醒通道
            <SettingHelp label="验证提醒通道">
              测试通知使用当前审批提示音。
              <template v-if="isMac">
              窗口在前台时，测试通知会<strong>延迟 5 秒发送</strong>，请在此期间切到其他应用查看横幅。
              </template>
              <template v-else>
              点击后请留意屏幕通知横幅。
              </template>
            </SettingHelp>
          </div>
        </div>
        <div class="controls">
          <n-button size="small" :disabled="chimeBusy || !alertChime" :loading="testingNotify" @click="testNotification">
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

    <FloatSettings id="sec-float" />

    <n-card id="sec-mcp" size="small">
      <template #header>
        <h2 class="section-title"><n-icon :component="GitNetworkOutline" aria-hidden="true" />AI 安全管线（MCP 接入）</h2>
      </template>
      <n-alert v-if="guard?.loadError" type="error" title="安全配置需要修复">
        {{ guard.loadError }} 保存后需手动开启 MCP。
        <n-button size="small" :loading="savingRules" @click="saveRules('repair')">用当前表单修复完整策略</n-button>
      </n-alert>
      <div class="row">
        <div class="label">
          <div class="field-title">
            允许 AI 通过 MCP 操作服务器
            <SettingHelp label="允许 AI 通过 MCP 操作服务器">
              关闭后 sidecar 的所有工具调用直接拒绝。每台服务器还可单独设置「允许 AI」开关；
              AI 命令经泄露防护 → 模式判定 → 黑名单/白名单 → 人工审批多层管线，全程审计
            </SettingHelp>
          </div>
        </div>
        <n-switch aria-label="允许 AI 通过 MCP 操作服务器"
          :aria-disabled="!guard || !!guard.loadError" :disabled="!guard || !!guard.loadError"
          :value="guard?.aiEnabled ?? false" @update:value="toggleAi" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            MCP 客户端配置
            <SettingHelp label="MCP 客户端配置">
              将以下配置加入 Claude Desktop / Cursor 的 MCP 设置；token 每次启动应用后自动更新，无需改配置
            </SettingHelp>
          </div>
        </div>
        <n-button size="small" @click="copy(mcpInfo?.configJson ?? '', '配置 JSON')">复制配置</n-button>
      </div>
      <pre class="pre">{{ mcpInfo?.configJson ?? "（应用启动后生成）" }}</pre>
    </n-card>

    <n-card id="sec-policy" size="small">
      <template #header>
        <h2 class="section-title">
          <n-icon :component="OptionsOutline" aria-hidden="true" />
          AI 高级策略
          <n-tag v-if="policyDirty" size="tiny" type="warning" :bordered="false">有未保存的改动</n-tag>
          <n-tag v-else-if="readonly" size="tiny" type="success" :bordered="false">只读模式已生效</n-tag>
        </h2>
      </template>
      <div class="row">
        <div class="label">
          <div class="field-title">
            只读模式
            <SettingHelp label="只读模式">
              开启后 AI 的一切写入操作被硬拒绝：文件写入/追加/上传/回滚全拒，
              命令按子命令逐段检查，含 rm/cp/ln/chmod/systemctl restart 等写入特征即拒（无审批逃生口）；
              写到 /dev/null 的重定向不算写入，命令替换（$( )、反引号）在受限模式下直接拒。适合临时排查场景。
              <strong>改动要点本卡片底部的「保存高级策略」才会落库生效</strong>（重启应用后依然保留）
            </SettingHelp>
          </div>
        </div>
        <n-switch v-model:value="readonly" aria-label="只读模式" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            AI 调用速率限制
            <SettingHelp label="AI 调用速率限制">
              每分钟最多允许的 AI 工具调用次数，防止 Agent 失控循环。设为 0 表示不限
            </SettingHelp>
          </div>
        </div>
        <n-input-number v-model:value="ratePerMin" :min="0" :max="600" :input-props="{ 'aria-label': 'AI 调用速率限制' }" style="width: 150px">
          <template #suffix>次/分</template>
        </n-input-number>
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            严格分组（全部审批）
            <SettingHelp label="严格分组（全部审批）">
              这些分组的服务器上，AI 的所有命令（包括只读命令与观测五件套）都需要人工批准
            </SettingHelp>
          </div>
        </div>
        <n-select
          v-model:value="strictGroups"
          aria-label="严格分组"
          :options="groupOptions"
          multiple
          clearable
          placeholder="选择分组"
          style="width: 240px"
        />
      </div>
      <template #footer>
        <n-button type="primary" :loading="savingRules" :disabled="!guard || !!guard.loadError" @click="saveRules('policy')">
          保存高级策略
        </n-button>
      </template>
    </n-card>

    <n-card id="sec-review" size="small">
      <template #header>
        <h2 class="section-title">
          <n-icon :component="ShieldCheckmarkOutline" aria-hidden="true" />
          AI 智能审查
          <n-tag size="small" :bordered="false">实验性</n-tag>
          <SettingHelp label="AI 智能审查">
            通过静态检查且符合送审条件的命令可交给指定模型审查。模型不能放宽本机安全规则。所选服务会收到系统提示词、工具、静态判定和待审命令。
            服务器上下文默认关闭。使用本机模型可将这些信息留在本机。
          </SettingHelp>
        </h2>
      </template>
      <div class="row">
        <div class="label">
          <div>启用 AI 审查</div>
          <div v-if="!rv" class="desc">{{ rvLoading ? "正在读取审查配置…" : "审查配置读取失败" }}</div>
          <div v-else-if="rv.keyUnreadable" class="desc" role="alert">
            无法读取审查 Key，配置文本已隐藏。{{ rv.enabled ? keyFailureMessages[rv.failurePolicy] : "AI 审查已关闭。" }}
            {{ rv.enabled ? "请先关闭审查并保存，再清除无法读取的密钥。" : "请确认清除密钥并保存，然后核对配置、重新填写密钥并验证。" }}
          </div>
          <div v-else-if="rv.loadError" class="desc" role="alert">{{ rv.loadError }}。单台和批量命令已暂停。请重新配置并保存，或明确保存为关闭。</div>
          <div v-else class="desc">当前{{ rv.enabled ? "已启用" : "已关闭" }}{{ rvEnabled !== rv.enabled ? " · 开关变更待保存" : "" }}</div>
        </div>
        <n-button v-if="!rv && !rvLoading" size="small" @click="loadReview">重新读取</n-button>
        <n-switch v-if="rv && (!rv.keyUnreadable || rv.enabled)" v-model:value="rvEnabled" :disabled="rvSaving" aria-label="启用 AI 审查" />
      </div>
      <div v-if="rv && !rv.keyUnreadable" class="row">
        <div class="label">
          <div class="field-title">
            仅高危命令转人工审批
            <n-tag v-if="rvEnabled && rvDangerOnly !== rvSavedDangerOnly" size="tiny" type="warning">待保存</n-tag>
            <n-tag v-else-if="rvEnabled && rvDangerOnly" size="tiny" type="success" :bordered="false">已启用</n-tag>
          </div>
          <div v-if="!rvEnabled" class="desc">启用 AI 审查后可开启。开启后仅真正高危或未确认安全的命令交给人工审核。</div>
          <div v-else-if="rvDangerOnly" class="desc low-risk-warning">
            {{ !rvSavedDangerOnly || !rv.enabled ? "保存后，" : "" }}AI 仅识别任务意图是否危险、破坏性或不可恢复，不因命令含脱敏敏感信息或常规写入/重启一刀切转审批；硬黑名单、破坏性命令、管道脚本与严格分组仍严格兜底。
          </div>
          <div v-else class="desc">
            默认关闭。开启后可大幅减少日常运维（如 curl 健康检查、常规查询）的人工审批次数。
          </div>
        </div>
        <n-switch :value="rvDangerOnly" aria-label="仅高危命令转人工审批"
          :disabled="!rvCanChangeDangerOnly || rvDangerOnlyConfirming" @update:value="changeDangerOnly" />
      </div>
      <n-modal v-model:show="rvDangerOnlyConfirming" preset="card" title="开启「仅高危命令转人工审批」？"
        size="small" :mask-closable="false" style="width:min(480px,92vw)">
        <div class="low-risk-notice">
          <n-alert type="warning" title="权限边界说明">
            开启后，ServerDesk 会将日常运维命令（含脱敏后的参数、常规写入/重启、curl/wget/systemctl 及 .env/.pem 相关检查）先交由 AI 识别操作意图，仅危险、破坏性或不可恢复的意图才转人工审批。
          </n-alert>
          <p><strong>可自动放行：</strong>经 AI 确认为正常、可控、可恢复意图的操作（含只读诊断、健康检查、常规配置写入、服务重启及脱敏后的带参查询，送审前凭据仍自动脱敏为 [REDACTED]）。</p>
          <p><strong>始终拦截或转人工：</strong>硬黑名单、~/.ssh 密钥目录、严格分组、用户自定义规则、破坏性命令（rm -rf / mkfs / dd / kill -9 / 防火墙 / 删库 / chmod 777）及管道执行远端脚本（curl | sh）。</p>
          <p><strong>免责声明</strong><br />AI 判定存在误判可能。请仅在授权环境开启，并自行承担自动执行风险。</p>
          <p class="desc">确认后还需点击「保存 AI 审查配置」才会生效。</p>
        </div>
        <template #footer>
          <div class="controls low-risk-actions">
            <n-button @click="rvDangerOnlyConfirming = false">取消</n-button>
            <n-button type="warning" :disabled="!rvCanChangeDangerOnly" @click="acknowledgeDangerOnly">我已了解风险，确认开启</n-button>
          </div>
        </template>
      </n-modal>
      <div v-if="rv && !rv.keyUnreadable" class="row">
        <div class="label">
          <div class="field-title">
            低风险仍需人工审批
            <n-tag v-if="rvEnabled && !rvDangerOnly && rvLowRiskManual !== rvSavedLowRiskManual" size="tiny" type="warning">待保存</n-tag>
          </div>
          <div v-if="!rvEnabled" class="desc">启用 AI 审查后可调整。重新启用时默认保留人工审批。</div>
          <div v-else-if="rvDangerOnly" class="desc">已由「仅高危命令转人工审批」接管。</div>
          <div v-else-if="rvLowRiskManual" class="desc">
            当 AI 将只读查询判为低风险但建议复核时，仍由你批准。关闭后，符合条件的查询可自动执行。
          </div>
          <div v-else class="desc low-risk-warning">
            {{ rvSavedLowRiskManual || !rv.enabled ? "保存后，" : "" }}本机规则允许的低风险只读查询可自动执行。严格分组和强制审批规则仍然有效。
          </div>
        </div>
        <n-switch :value="rvLowRiskManual" aria-label="低风险仍需人工审批"
          :disabled="!rvCanChangeLowRisk || rvLowRiskConfirming" @update:value="changeLowRisk" />
      </div>
      <n-modal v-model:show="rvLowRiskConfirming" preset="card" title="关闭低风险人工审批？"
        size="small" :mask-closable="false" style="width:min(460px,92vw)">
        <div class="low-risk-notice">
          <n-alert type="warning" title="风险提示">
            对本机规则允许的只读查询，若 AI 判定风险低但建议人工确认，ServerDesk 可以直接执行。AI 可能误判，查询也可能暴露敏感信息或增加服务器负载。
          </n-alert>
          <p>严格分组和强制审批规则仍然有效。AI 建议拒绝或审查异常时，仍按原策略处理。</p>
          <p><strong>免责声明</strong><br />ServerDesk 无法保证每次判断都准确。请仅在已获授权的环境中使用，并自行承担自动执行的风险和后果。</p>
          <p class="desc">确认后还需点击「保存 AI 审查配置」才会生效。</p>
        </div>
        <template #footer>
          <div class="controls low-risk-actions">
            <n-button @click="rvLowRiskConfirming = false">取消</n-button>
            <n-button type="warning" :disabled="!rvCanChangeLowRisk" @click="acknowledgeLowRisk">我已了解风险，确认关闭</n-button>
          </div>
        </template>
      </n-modal>
      <ReviewHealth v-if="rv" :info="rv" />
      <div v-if="rv?.keyUnreadable && !rv.enabled" class="row">
        <div class="label">清除已保存的 API Key<div class="desc">仅删除无法读取的密钥，保留原服务配置。</div></div>
        <n-switch v-model:value="rvClearKey" :disabled="rvSaving" aria-label="清除已保存的 API Key" />
      </div>
      <template v-if="rv && !rv.keyUnreadable">
      <div class="row">
        <div class="label">
          <div class="field-title">
            供应商预设
            <SettingHelp label="供应商预设">
              只做默认值填充，以下字段仍可手改
            </SettingHelp>
          </div>
        </div>
        <n-select :options="presetOptions" aria-label="供应商预设" class="model-field" @update:value="applyPreset" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            协议
            <SettingHelp label="协议">
              决定请求格式与端点拼接；预设「Anthropic Claude」会自动选中
            </SettingHelp>
          </div>
        </div>
        <n-select v-model:value="rvProtocol" :options="protocolOptions" aria-label="协议" class="model-field" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            BaseUrl
            <SettingHelp label="BaseUrl">
              服务根地址，按协议拼接端点：OpenAI → {base}/chat/completions；Anthropic → {base}/v1/messages。本机服务可用 http://127.0.0.1
            </SettingHelp>
          </div>
        </div>
        <n-input
          v-model:value="rvBaseUrl"
          :placeholder="rvProtocol === 'anthropic' ? 'https://api.anthropic.com' : 'https://api.deepseek.com/v1'"
          :input-props="{ 'aria-label': 'BaseUrl' }"
          class="model-field"
        />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            API Key
            <SettingHelp label="API Key">
              远端服务必填，本机回环可留空。
              切换地址或协议后，请按新服务要求填写 Key。
            </SettingHelp>
          </div>
          <div class="desc">已保存：{{ rv.keyMask || "未配置" }}</div>
        </div>
        <n-input
          v-model:value="rvKeyInput"
          :disabled="rvClearKey"
          type="password"
          show-password-on="click"
          :placeholder="rvClearKey ? '保存后清除' : 'sk-…'"
          :input-props="{ 'aria-label': 'API Key' }"
          class="model-field"
        />
      </div>
      <div v-if="rv.hasKey" class="row">
        <div class="label">
          <div class="field-title">
            清除已保存的 API Key
            <SettingHelp label="清除已保存的 API Key">
              本机免鉴权服务可直接清除。使用远端服务时，请先关闭审查并保存，再清除密钥。
            </SettingHelp>
          </div>
        </div>
        <n-switch v-model:value="rvClearKey" aria-label="清除已保存的 API Key" @update:value="rvKeyInput = ''" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            模型名称
            <SettingHelp label="模型名称">
              需兼容所选协议（OpenAI chat/completions 或 Anthropic messages）
            </SettingHelp>
          </div>
        </div>
        <n-input v-model:value="rvModel" placeholder="openbmb/minicpm5-2b:latest" :input-props="{ 'aria-label': '模型名称' }" class="model-field" />
      </div>
      <ReviewBudget
        v-model:timeout-ms="rvTimeoutMs"
        v-model:max-tokens="rvMaxTokens"
        v-model:retry-truncated="rvRetryTruncated"
      />
      <div class="row">
        <div class="label">
          <div class="field-title">
            审查失败时（超时 / 网络 / 解析）
            <SettingHelp label="审查失败时（超时 / 网络 / 解析）">
              仅对静态规则已放行的命令生效。连续 3 次服务故障会暂停调用 60 秒。认证失败和模型输出异常不计入熔断。
            </SettingHelp>
          </div>
        </div>
        <n-select v-model:value="rvFailurePolicy" :options="failurePolicyOptions" aria-label="审查失败策略" style="width: 220px" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            AI 判「拒绝」时
            <SettingHelp label="AI 判「拒绝」时">
              「直接拒绝」只适用于静态规则原本放行的命令。静态规则要求审批时，模型异步补充意见。
            </SettingHelp>
          </div>
        </div>
        <n-select v-model:value="rvDenyMode" :options="denyModeOptions" aria-label="AI 拒绝策略" style="width: 220px" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            发送服务器分组 / 名称
            <SettingHelp label="发送服务器分组 / 名称">
              默认关闭（不向模型发送主机名等资产信息）；开启可提升分组场景下的判定质量
            </SettingHelp>
          </div>
        </div>
        <n-switch v-model:value="rvSendCtx" aria-label="发送服务器分组和名称" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            系统提示词（可自定义）
            <SettingHelp label="系统提示词（可自定义）">
              告诉模型如何判定命令风险的角色设定与标准。当前内容即生效内容：
              与内置默认一致时按默认处理（后续版本升级默认会自动跟随），改动后按你写的判定。
              提示词随请求发送给所选服务，请勿填写凭据或其他敏感信息。
            </SettingHelp>
          </div>
        </div>
        <n-button size="small" :disabled="rvSystemPrompt.trim() === rvActiveDefaultPrompt.trim()" @click="restoreDefaultPrompt">恢复默认</n-button>
      </div>
      <textarea
        v-model="rvSystemPrompt"
        class="rules-input rv-prompt-input"
        rows="5"
        spellcheck="false"
        aria-label="AI 审查系统提示词"
      />
      <p v-if="rvPromptDirty" class="hint" style="margin: 6px 0 0">
        提示词有未保存的改动。
      </p>
      <div class="row">
        <div class="label">
          <div>审查调试</div>
          <div v-if="draftValidated" class="desc">当前配置验证通过</div>
        </div>
        <n-button size="small" :disabled="rvSaving" @click="debuggerOpen = true">打开调试面板</n-button>
      </div>
      <ReviewDebugger
        v-model:show="debuggerOpen"
        v-model:timeout-ms="rvTimeoutMs"
        v-model:max-tokens="rvMaxTokens"
        v-model:retry-truncated="rvRetryTruncated"
        v-model:prompt="rvSystemPrompt"
        :config="rvDraft"
        :api-key="rvKeyInput.trim()"
        :clear-key="rvClearKey"
        :needs-validation="rvSaveNeedsTest"
        @validated="draftValidated = $event"
      />
      </template>
      <template #footer>
        <n-button type="primary" :loading="rvSaving" :disabled="!rvCanSave" @click="saveReview">保存 AI 审查配置</n-button>
        <span v-if="rvSaveNeedsTest" class="hint rv-save-hint">请在调试面板验证配置后保存</span>
        <span v-else-if="rv?.enabled && !rvEnabled" class="hint rv-save-hint">本次仅关闭审查，保留原配置和密钥。</span>
      </template>
    </n-card>

    <n-card id="sec-rules" size="small">
      <template #header>
        <h2 class="section-title"><n-icon :component="CodeSlashOutline" aria-hidden="true" />命令安全规则（可自定义）</h2>
      </template>
      <div class="row" style="margin-bottom: 10px">
        <div class="label">
          <div class="field-title">
            判定模式
            <SettingHelp label="判定模式">
              默认使用黑名单模式。开启白名单后，复合命令的各段都要通过检查。内置只读观测模板不套用白名单。
              两种模式都会执行凭据泄露防护，命中审批规则或严格分组时仍需人工确认。
            </SettingHelp>
          </div>
        </div>
        <n-select v-model:value="modeValue" :options="modeOptions" aria-label="判定模式" style="width: 160px" />
      </div>
      <div v-if="whitelistMode" class="row" style="margin-bottom: 10px">
        <div class="label">
          <div class="field-title">
            白名单条目
            <SettingHelp label="白名单条目">
              每行填写一个子串。每段子命令都要匹配至少一条白名单规则，仍需通过其他安全检查。
            </SettingHelp>
          </div>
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
            <SettingHelp label="硬拦截">命中即拒绝。每行填写一个匹配子串。</SettingHelp>
          </div>
          <textarea v-model="denyText" aria-label="硬拦截条目" class="rules-input resize-none" rows="10" spellcheck="false" />
        </div>
        <div>
          <div class="rule-title">
            <n-tag size="small" type="warning" :bordered="false">需审批</n-tag>
            <SettingHelp label="需审批">
              每行一条。普通自定义规则按子串匹配。内置的 dd、mount、umount 等规则会区分命令与参数中的字段名。
              curl 和 wget 发起网络请求仍需审批。命中规则后，AI 意见不能取消审批，120 秒内未处理将自动拒绝。
            </SettingHelp>
          </div>
          <textarea v-model="approvalText" aria-label="需审批条目" class="rules-input resize-none" rows="10" spellcheck="false" />
        </div>
      </div>

      <template #footer>
        <n-button type="primary" :loading="savingRules" :disabled="!guard || !!guard.loadError" @click="saveRules('rules')">
          保存安全规则
        </n-button>
      </template>
    </n-card>
    <n-card id="sec-update" size="small">
      <template #header>
        <h2 class="section-title"><n-icon :component="RefreshCircleOutline" aria-hidden="true" />应用更新</h2>
      </template>
      <div class="row">
        <div class="label">
          <div class="field-title">
            当前版本
            <SettingHelp label="应用更新">
              启动 3 秒后自动检查，之后每 6 小时检查一次。选择「下次再说」后，同一版本的自动提醒暂停 24 小时。
              确认更新后，应用会校验签名并下载安装，然后重启。Linux 的 AppImage 支持应用内更新，deb 和 rpm 通过包管理器更新。
            </SettingHelp>
          </div>
          <div class="desc">v{{ appVersion || "…" }}</div>
        </div>
        <n-button size="small" :loading="updatePromptRef?.checking" @click="updatePromptRef?.check(true)">
          检查更新
        </n-button>
      </div>
      <!-- 启动检查由 App.vue 的全局实例负责；这里再自动检查会变成「每次进设置都查一遍」 -->
      <UpdatePrompt ref="updatePromptRef" :auto-check="false" />
    </n-card>
    </div>
  </div>
</template>

<style scoped>
/* 左侧设置目录：sticky 跟随滚动，点击平滑跳转到对应卡片 */
.settings-layout {
  display: grid;
  grid-template-columns: 150px minmax(0, 1fr);
  gap: 16px;
  align-items: start;
  max-width: 1060px;
  margin-inline: auto;
}
.settings { container-type: inline-size; }
.settings > .n-card { scroll-margin-top: 16px; }
.settings > .n-card + .n-card { margin-top: 16px; }
.section-title, .controls, .field-title {
  display: flex;
  align-items: center;
  gap: 10px;
}
.section-title { margin: 0; font-size: 16px; font-weight: 600; }
.section-title > .n-icon { color: var(--accent); font-size: 19px; }
.field-title { gap: 4px; }
.controls { flex-wrap: wrap; gap: 8px; }
.settings-toc {
  position: sticky;
  top: 16px;
  display: flex;
  flex-direction: column;
  gap: 4px;
  border-inline-start: 1px solid var(--line);
  padding-inline-start: 8px;
}
.toc-item {
  position: relative;
  padding: 9px 12px;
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
  background: var(--accent-soft);
  color: var(--accent);
  font-weight: 600;
}
.toc-item[aria-current="location"]::before {
  position: absolute;
  content: "";
  inset: 6px auto 6px -9px;
  width: 2px;
  background: currentColor;
}
.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  min-height: 54px;
  padding: 12px 0;
  color: var(--emphasis);
}
.row + .row {
  border-top: 1px solid var(--line-soft);
}
.label { min-width: 0; overflow-wrap: anywhere; }
.model-field { width: min(55%, 360px); }
.desc {
  font-size: 12px;
  color: var(--muted);
  margin-top: 4px;
  max-width: 480px;
  line-height: 1.6;
}
.desc[role="alert"] { color: var(--danger); }
.low-risk-warning { color: var(--warning); }
.low-risk-notice { display: grid; gap: 12px; line-height: 1.65; }
.low-risk-notice p { margin: 0; }
.low-risk-actions { justify-content: flex-end; }
.pre, .rules-input {
  background: var(--canvas);
  border-radius: var(--radius-control);
  font: 12px/1.65 var(--mono);
  padding: 10px 12px;
}
.pre {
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
  color: inherit;
  border: 1px solid var(--line);
}
.rules-input:focus-visible { border-color: var(--accent); outline: 2px solid var(--accent-soft); }
.resize-none { resize: none; }
.test-result {
  margin-top: 4px;
  background: var(--canvas);
  font-size: 12px;
  line-height: 1.6;
  padding: 8px 10px;
  border-radius: 6px;
  word-break: break-all;
}
.test-result.ok { color: var(--success); }
.test-result.bad { color: var(--danger); }
.rv-prompt-input { margin-top: 2px; }
.rv-save-hint {
  margin-inline-start: 8px;
}
@container (max-width: 550px) {
  .row { flex-wrap: wrap; gap: 8px 14px; }
  .row > :last-child { max-width: 100%; }
  .rules-grid { grid-template-columns: 1fr; }
}
@media (max-width: 760px) {
  .settings-layout { grid-template-columns: minmax(0, 1fr); gap: 12px; }
  .settings-toc { position: static; flex-direction: row; overflow-x: auto; padding: 0; border: 0; }
  .toc-item { flex-shrink: 0; }
  .toc-item[aria-current="location"]::before { display: none; }
}
</style>
