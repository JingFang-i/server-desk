import { createApp } from "vue";
import { createPinia } from "pinia";
import { getCurrentWindow } from "@tauri-apps/api/window";
import "./styles.css";

/**
 * 主窗口与 AI 实时活动悬浮窗共用同一份前端产物，按窗口 label 分流：
 * - `main` → 完整应用
 * - `activity-float` → 只挂紧凑的活动面板，不跑保险库/更新/审批中心等主界面逻辑
 *   （各自独立 webview，事件流由 Tauri 广播，两边都会收到）
 */
function windowLabel(): string {
  try {
    return getCurrentWindow().label;
  } catch {
    // 纯浏览器预览没有 Tauri 运行时：按主窗口处理
    return "main";
  }
}

async function mountWindow() {
  const floating = windowLabel() === "activity-float";
  if (floating) document.documentElement.classList.add("is-float");
  const root = floating ? await import("./FloatApp.vue") : await import("./App.vue");
  createApp(root.default).use(createPinia()).mount("#app");
}

void mountWindow();
