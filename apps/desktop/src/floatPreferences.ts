import { onMounted, onUnmounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, type FloatPreferences } from "./api";

/** 设置页和悬浮窗共用原生菜单的偏好，先监听再读取，避免旧值覆盖刚做的选择。 */
export function useFloatPreferences() {
  const preferences = ref<FloatPreferences>({ opacity: 100, alwaysOnTop: true, autoCompact: true });
  let revision = 0;
  let disposed = false;
  let stop: UnlistenFn | undefined;

  function apply(value: FloatPreferences) {
    if (disposed || !value) return;
    revision++;
    preferences.value = value;
  }

  async function save(patch: Partial<FloatPreferences>) {
    const before = revision;
    const result = await api.setFloatPreferences(patch);
    if (revision === before) apply(result);
  }

  onMounted(async () => {
    stop = await listen<FloatPreferences>("float-preferences", ({ payload }) => apply(payload))
      .catch(() => undefined);
    if (disposed) return stop?.();
    const before = revision;
    const snapshot = await api.getFloatPreferences().catch(() => null);
    if (snapshot && revision === before) apply(snapshot);
  });
  onUnmounted(() => {
    disposed = true;
    stop?.();
  });
  return { preferences, save };
}
