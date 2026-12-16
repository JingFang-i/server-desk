import { computed, onUnmounted, shallowRef, watch, type ComputedRef } from "vue";
import { api, type FloatLayout, type FloatMode } from "./api";

type Frame = { layout: FloatLayout; mode: FloatMode; panel: boolean };

/** 保持原生尺寸变更有序。旧请求即使晚到，也不能让消失的气泡重新获取正文。 */
export function usePelicanLayout(request: ComputedRef<Frame | null>, failed: (frame: Frame) => void) {
  const applied = shallowRef<Frame | null>(null);
  const exhausted = shallowRef<Frame | null>(null);
  let syncing = false;
  let disposed = false;
  const retryDelays = [350, 1500];
  let attempt = 0;
  let retry: number | undefined;

  async function apply() {
    if (syncing || disposed) return;
    syncing = true;
    try {
      while (!disposed) {
        const frame = request.value;
        if (!frame) {
          applied.value = null;
          return;
        }
        try {
          await api.floatLayout(frame.layout, frame.mode, frame.panel);
          if (!disposed && request.value === frame) {
            applied.value = frame;
            return;
          }
        } catch {
          if (!disposed && request.value === frame) {
            applied.value = null;
            failed(frame);
            // 屏幕切换时短暂取不到坐标。只重试仍需要的被动布局，绝不自动重开审批正文或抢焦点。
            if (frame.layout !== "review" && attempt < retryDelays.length) {
              retry = window.setTimeout(() => {
                if (request.value === frame) void apply();
              }, retryDelays[attempt++]);
            } else {
              exhausted.value = frame;
            }
            return;
          }
        }
      }
    } finally {
      syncing = false;
    }
  }

  watch(request, () => {
    window.clearTimeout(retry);
    attempt = 0;
    void apply();
  }, { immediate: true, flush: "post" });
  onUnmounted(() => {
    disposed = true;
    window.clearTimeout(retry);
  });
  const frame = computed(() => applied.value && request.value === applied.value ? applied.value.layout : null);
  // 只在当前气泡等待原生回执期间隐藏待机姿态。重试耗尽后仍须显示待审批角标。
  const openingBubble = computed(() => {
    const target = request.value;
    return (target?.layout === "notice" || target?.layout === "review")
      && target !== applied.value && target !== exhausted.value;
  });
  return { frame, openingBubble };
}
