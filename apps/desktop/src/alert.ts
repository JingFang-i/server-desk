import { readonly, ref, shallowRef } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { api } from "./api";
import { prepareChime } from "./chimeImport";

export const CHIME_OPTIONS = [
  { value: "bell", label: "自行车铃（默认）" },
  { value: "dingdong", label: "经典叮咚" },
  { value: "coin", label: "街机金币" },
  { value: "scifi", label: "科幻通讯" },
  { value: "bubble", label: "水下气泡" },
  { value: "tada", label: "胜利号角" },
];

export type AlertKind = "approval" | "failure" | "disconnect";
export interface QuietHours { enabled: boolean; start: string; end: string }
interface AlertPreferences {
  failure: string;
  disconnect: string;
  quiet: QuietHours;
  custom: Record<AlertKind, boolean>;
}

const selected = shallowRef<string | null>(null);
const preferences = ref<AlertPreferences | null>(null);
const busy = shallowRef(false);
export const alertChime = readonly(selected);
export const chimeBusy = readonly(busy);
export const alertPreferences = readonly(preferences);

// 主窗口首次启动时迁移旧偏好。原生端已有设置时，旧网页存储不再参与选音。
export async function loadAlertChime() {
  if (busy.value || selected.value !== null) return;
  busy.value = true;
  try {
    const saved = await api.getAlertChime();
    if (saved !== null) {
      if (saved === "custom" || CHIME_OPTIONS.some(option => option.value === saved)) selected.value = saved;
      return;
    }
    const legacy = localStorage.getItem("serverdesk.alertChime.v2");
    const initial = CHIME_OPTIONS.find(option => option.value === legacy)?.value ?? "bell";
    await api.setAlertChime(initial);
    selected.value = initial;
  } catch {
    // 读取失败不覆盖原生设置。保留空值，允许在设置页重试。
    selected.value = null;
  } finally {
    busy.value = false;
  }
}

export async function loadAlertPreferences() {
  if (preferences.value) return;
  preferences.value = await invoke<AlertPreferences>("get_alert_preferences").catch(() => null);
}

export function selectedChime(kind: AlertKind) {
  return kind === "approval" ? selected.value : preferences.value?.[kind] ?? null;
}

function updateChoice(kind: AlertKind, id: string) {
  if (kind === "approval") selected.value = id;
  else if (preferences.value) preferences.value[kind] = id;
}

// 保存、试听、导入共用一个锁，避免离开设置页后迟到的回执覆盖新选择。
async function change(work: () => Promise<void>) {
  if (busy.value) return;
  busy.value = true;
  try {
    await work();
  } finally {
    busy.value = false;
  }
}

async function play(kind: AlertKind, changed: boolean) {
  try {
    if (kind === "approval") await api.playAlertSound();
    else await invoke("play_routine_sound", { kind });
  } catch (error) {
    // 只展示播放器的明确诊断，不将数据库或系统异常原文带到设置页面。
    const reason = typeof error === "string" && /^提示音(缺少播放组件|播放失败，请检查 PulseAudio|播放超时)/.test(error)
      ? error.replace(/^提示音/, "") : "试听失败，请检查音频输出设备";
    throw new Error(changed ? "提示音已保存，但" + reason : reason);
  }
}

export function previewAlertChime(next?: string, kind: AlertKind = "approval") {
  return change(async () => {
    const previous = selectedChime(kind);
    if (!previous) return;
    const changed = next !== undefined && next !== previous;
    if (changed) {
      try {
        if (kind === "approval") await api.setAlertChime(next);
        else await invoke("set_routine_chime", { kind, chime: next });
        updateChoice(kind, next);
      } catch {
        throw new Error(kind === "approval" ? "审批提示音未保存，请重试" : "提醒设置未保存，请重试");
      }
    }
    if (selectedChime(kind) !== "off") await play(kind, changed);
  });
}

export function importChime(kind: AlertKind, file: File) {
  return change(async () => {
    if (!preferences.value) return;
    const pcm = await prepareChime(file);
    await invoke("import_alert_chime", { kind, pcm });
    preferences.value.custom[kind] = true;
    updateChoice(kind, "custom");
    await play(kind, true);
  });
}

export function removeChime(kind: AlertKind) {
  return change(async () => {
    if (!preferences.value) return;
    await invoke("remove_alert_chime", { kind });
    preferences.value.custom[kind] = false;
    if (selectedChime(kind) === "custom") updateChoice(kind, kind === "approval" ? "bell" : "off");
  });
}

export function setQuietHours(patch: Partial<QuietHours>) {
  return change(async () => {
    if (!preferences.value) return;
    const quiet = { ...preferences.value.quiet, ...patch };
    await invoke("set_quiet_hours", { quiet });
    preferences.value.quiet = quiet;
  });
}
