import { onScopeDispose, ref } from "vue";

/** 前一条处理完时下一条按钮可能出现在原位，给连续点击留出间隔。 */
export function useApprovalPause() {
  const paused = ref(false);
  let timer: number | undefined;
  function pause() {
    paused.value = true;
    window.clearTimeout(timer);
    timer = window.setTimeout(() => { paused.value = false; }, 500);
  }
  onScopeDispose(() => window.clearTimeout(timer));
  return { paused, pause };
}
