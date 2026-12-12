<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import FloatSettings from "../components/FloatSettings.vue";
import {
  NAlert,
  NButton,
  NCard,
  NEmpty,
  NIcon,
  NInput,
  NInputNumber,
  NSelect,
  NSwitch,
  NTag,
  useMessage,
  type SelectOption,
} from "naive-ui";
import {
  CodeSlashOutline, GitNetworkOutline, LockClosedOutline, NotificationsOutline,
  OptionsOutline, RefreshCircleOutline, ShieldCheckmarkOutline,
} from "@vicons/ionicons5";
import { getVersion } from "@tauri-apps/api/app";
import ReviewDebugger from "../components/ReviewDebugger.vue";
import SettingHelp from "../components/SettingHelp.vue";
import UpdatePrompt from "../components/UpdatePrompt.vue";
import { api, type GuardInfo, type GuardRules, type McpInfo, type ReviewConfig, type ReviewEntry, type ReviewInfo, type ReviewProtocol, type VaultStatus } from "../api";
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
  { id: "sec-float", label: "鹈鹕悬浮窗" },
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

/** 试听原生系统音：不经过 WebView 音频上下文，验证系统输出通道 */
async function playSystemSound() {
  try {
    await api.playAlertSound();
    message.info("已请求播放系统提示音，音量由系统控制");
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
const rvClearKey = ref(false);
const rvTimeoutMs = ref(4000);
const rvMaxTokens = ref(120);
const rvFailurePolicy = ref("escalate");
const rvDenyMode = ref("escalate");
const rvSendCtx = ref(false);
const rvSystemPrompt = ref("");
const rvDefaultPrompt = ref("");
const rvSaving = ref(false);
const debuggerOpen = ref(false);
const draftValidated = ref(false);
const rvRecent = ref<ReviewEntry[]>([]);
const rvRecentLoading = ref(false);
let rvDraftVersion = 0;

const providerPresets: {
  label: string; baseUrl: string; model: string; protocol?: ReviewProtocol; timeoutMs?: number; maxTokens?: number;
}[] = [
  { label: "本地 Ollama（零出网）", baseUrl: "http://127.0.0.1:11434/v1", model: "openbmb/minicpm5-2b:latest", timeoutMs: 30000, maxTokens: 512 },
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
  rvClearKey.value = false;
}

async function loadReview() {
  try {
    fillReviewForm(await api.aiReviewInfo());
  } catch (e) {
    message.error(String(e));
  }
}

function onReviewRecordsToggle(event: Event) {
  if ((event.currentTarget as HTMLDetailsElement).open) void refreshReviewRecords();
}

async function refreshReviewRecords() {
  if (rvRecentLoading.value) return;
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
  promptVersion: rv.value?.promptVersion ?? "v5",
  systemPrompt: rvSystemPrompt.value.trim() === rvDefaultPrompt.value.trim() ? "" : rvSystemPrompt.value.trim(),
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
    draft.maxTokens !== saved.maxTokens || draft.sendServerContext !== saved.sendServerContext;
});
const rvSaveNeedsTest = computed(() => rvNeedsTest.value && !draftValidated.value);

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
    const info = await api.aiReviewSave(cfg, key, rvClearKey.value);
    if (!disabling && version === rvDraftVersion && enabled === rvEnabled.value) fillReviewForm(info);
    else {
      if (version === rvDraftVersion) rvClearKey.value = false;
      rv.value = info;
    }
    message.success(info.enabled ? "AI 审查配置已保存并热生效" : "AI 审查已关闭");
  } catch (e) {
    message.error(String(e));
  } finally {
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
        <n-button size="small" @click="lockNow">立即锁定</n-button>
      </div>
      <template #footer>
        <n-button type="primary" :loading="saving" @click="save">保存设置</n-button>
      </template>
    </n-card>

    <n-card id="sec-alerts" size="small">
      <template #header>
        <h2 class="section-title">
          <n-icon :component="NotificationsOutline" aria-hidden="true" />
          审批提醒与声音
          <SettingHelp label="审批提醒">
            应用内提示音在窗口内响（未处理每 30 秒重复）；
            系统通知在后台也可达（带系统音效 + 程序坞/任务栏提醒）。
          </SettingHelp>
        </h2>
      </template>
      <div class="row">
        <div class="label">
          <div class="field-title">
            提示音（应用内）
            <SettingHelp label="提示音（应用内）">
              受浏览器自动播放策略约束：需要点击「启用」完成一次授权并试听；切换风格会立即播一声当前音色
            </SettingHelp>
          </div>
        </div>
        <div class="controls">
          <n-tag size="small" :type="audio === 'running' ? 'success' : 'warning'" :bordered="false">
            {{ audio === "running" ? "已启用" : "未启用" }}
          </n-tag>
          <n-select
            v-model:value="chime"
            aria-label="应用内提示音"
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
          <div class="field-title">
            系统通知（后台可达）
            <SettingHelp label="系统通知（后台可达）">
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
              「试听系统音」直接播放 OS 提示音（不经过 WebView 音频上下文，可用来排除浏览器自动播放策略）；
              「发送测试通知」走正式投递路径并把系统的报错带回来。
              <template v-if="isMac">
              窗口在前台时 ServerDesk 在 macOS 使用应用内提醒，
              所以前台点击会<strong>延迟 5 秒投递</strong>——请在这 5 秒内切到别的应用（或桌面）看右上角
              </template>
              <template v-else>
              点击后请留意屏幕通知横幅。
              </template>
            </SettingHelp>
          </div>
        </div>
        <div class="controls">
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
            启用后，AI 的每条命令在静态规则判定之后，会再交给一个你配置的模型做语义安全审查；
            结论只会让判定更严格。所选服务会收到系统提示词、工具、静态判定和待审命令。
            服务器上下文默认关闭。使用本机模型可将这些信息留在本机。
          </SettingHelp>
        </h2>
      </template>
      <div class="row">
        <div class="label">
          <div>启用 AI 审查</div>
          <div v-if="rv?.loadError" class="desc" role="alert">{{ rv.loadError }}。单台和批量命令已暂停。请重新配置并保存，或明确保存为关闭。</div>
          <div v-else-if="rv?.keyUnreadable" class="desc" role="alert">无法读取审查 Key，配置文本已隐藏。{{ rv.enabled ? keyFailureMessages[rv.failurePolicy] : "AI 审查已关闭。" }}请解锁保险库或重新配置 Key。</div>
          <div v-else class="desc">当前{{ rv?.enabled ? "已启用" : "已关闭" }}{{ rv && rvEnabled !== rv.enabled ? " · 开关变更待保存" : "" }}</div>
        </div>
        <n-switch v-model:value="rvEnabled" aria-label="启用 AI 审查" />
      </div>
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
          <div class="desc">已保存：{{ rv?.keyMask || "未配置" }}</div>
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
      <div v-if="rv?.hasKey" class="row">
        <div class="label">
          <div class="field-title">
            清除已保存的 API Key
            <SettingHelp label="清除已保存的 API Key">
              开启后试审使用免鉴权请求，保存后删除旧 Key。远端服务清除 Key 前需关闭审查。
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
      <div class="row">
        <div class="label">
          <div class="field-title">
            审查超时
            <SettingHelp label="审查超时">
              单次审查最长等待；超时按「失败策略」处理。推理型模型建议 8000ms 以上
            </SettingHelp>
          </div>
        </div>
        <n-input-number v-model:value="rvTimeoutMs" :min="1000" :max="15000" :step="500" :input-props="{ 'aria-label': '审查超时' }" style="width: 170px">
          <template #suffix>ms</template>
        </n-input-number>
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            输出 token 预算
            <SettingHelp label="输出 token 预算">
              推理模型（DeepSeek-R1、MiniCPM 等）建议 ≥512；过小会截断思维链导致审查失败
            </SettingHelp>
          </div>
        </div>
        <n-input-number v-model:value="rvMaxTokens" :min="64" :max="4096" :step="64" :input-props="{ 'aria-label': '输出 token 预算' }" style="width: 170px" />
      </div>
      <div class="row">
        <div class="label">
          <div class="field-title">
            审查失败时（超时 / 网络 / 解析）
            <SettingHelp label="审查失败时（超时 / 网络 / 解析）">
              此设置处理静态规则放行后的失败。连续失败 3 次后暂停调用模型 60 秒。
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
        <n-button size="small" :disabled="!rv || rvSystemPrompt.trim() === rvDefaultPrompt.trim()" @click="restoreDefaultPrompt">恢复默认</n-button>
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
        <n-button size="small" :disabled="rvSaving || !rv" @click="debuggerOpen = true">打开调试面板</n-button>
      </div>
      <ReviewDebugger
        v-model:show="debuggerOpen"
        v-model:timeout-ms="rvTimeoutMs"
        v-model:max-tokens="rvMaxTokens"
        v-model:prompt="rvSystemPrompt"
        :config="rvDraft"
        :api-key="rvKeyInput.trim()"
        :clear-key="rvClearKey"
        :needs-validation="rvSaveNeedsTest"
        @validated="draftValidated = $event"
      />
      <template #footer>
        <n-button type="primary" :loading="rvSaving" :disabled="!rv || rvSaveNeedsTest" @click="saveReview">保存 AI 审查配置</n-button>
        <span v-if="rvSaveNeedsTest" class="hint rv-save-hint">请在调试面板验证配置后保存</span>
      </template>
      <details class="rv-recent" @toggle="onReviewRecordsToggle">
        <summary>最近审查记录</summary>
        <n-button size="tiny" :loading="rvRecentLoading" @click="refreshReviewRecords">刷新</n-button>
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
      </details>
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
              黑名单：默认——除黑名单/审批名单外都放行。
              白名单：只放行命中白名单的子命令，其余直接拒（生产环境推荐）。
              复合命令（;、&&、||、|）逐段匹配，任何一段未命中即整体拒绝；
              应用内置的只读观测模板不套用白名单。凭据泄露防护为优先级最高的固定规则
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
              子命令命中任意一条即放行（子串匹配，每行一条）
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
            <SettingHelp label="需审批">每行填写一个匹配子串。命中后需要人工批准，120 秒超时自动拒绝。</SettingHelp>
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
.rv-recent { margin-top: 16px; }
.rv-recent summary {
  cursor: pointer;
  margin-bottom: 8px;
  font-weight: 600;
  font-size: 13px;
}

.rv-prompt-input { margin-top: 2px; }
.rv-recent-item {
  display: grid;
  gap: 4px;
  padding: 9px 0;
  border-bottom: 1px solid var(--line-soft);
  font-size: 12px;
  overflow-wrap: anywhere;
}
.rv-record-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px 10px;
}
.rv-tool { font-family: var(--mono); color: var(--muted); }
.rv-reason { color: var(--emphasis); }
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
