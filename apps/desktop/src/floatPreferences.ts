import { onMounted, onUnmounted, shallowRef } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, type FloatPreferences } from "./api";

/** 先监听再读取。托盘或另一个窗口已更新时，忽略更早发出的查询或写入回执。 */
function useFloatSetting<T>(event: string, initial: T, read: () => Promise<T>, onReadError?: () => void) {
  const value = shallowRef(initial);
  let revision = 0;
  let disposed = false;
  let stop: UnlistenFn | undefined;

  async function sync(request: () => Promise<T>) {
    const version = ++revision;
    const next = await request();
    if (!disposed && version === revision && next != null) value.value = next;
  }

  onMounted(async () => {
    stop = await listen<T>(event, ({ payload }) => {
      if (disposed || payload == null) return;
      revision++;
      value.value = payload;
    }).catch(() => undefined);
    if (disposed) return stop?.();
    if (!revision) await sync(read).catch(() => {
      if (!disposed && revision === 1) onReadError?.();
    });
  });
  onUnmounted(() => {
    disposed = true;
    stop?.();
  });
  return { value, sync };
}

export function useFloatEnabled(onReadError?: () => void) {
  const { value: enabled, sync } = useFloatSetting<boolean | null>(
    "float-enabled", null, api.getFloatEnabled, onReadError,
  );
  function setEnabled(active: boolean) {
    return sync(async () => {
      await api.setFloatEnabled(active);
      return active;
    });
  }
  return { enabled, setEnabled };
}

export function useFloatPreferences(onReadError?: () => void) {
  const { value: preferences, sync } = useFloatSetting<FloatPreferences>(
    "float-preferences", { mode: "tray", opacity: 100, alwaysOnTop: true, autoCompact: true },
    api.getFloatPreferences, onReadError,
  );
  const save = (patch: Partial<FloatPreferences>) => sync(() => api.setFloatPreferences(patch));
  return { preferences, save };
}
