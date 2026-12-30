// 3D 空间机房舞台与各业务视图的共享状态总线。
// Three.js 场景对象、相机与高频投影节点严禁放入响应式状态中。
import { computed, ref, shallowRef } from "vue";
import { defineStore } from "pinia";
import type { ServerConfig } from "../api";
import type { GridConnState, GridGroup, GridHealthInfo } from "../components/ServerOpticalGrid.vue";

export type StageMode = "locked" | "interactive" | "ambient";
export type StatusFilterKey = "all" | "connected" | "error" | "disconnected";

export interface SpatialHandlers {
  onSelect?: (id: string) => void;
  onConnect?: (server: ServerConfig) => void;
  onDisconnect?: (server: ServerConfig) => void;
  onCancelConnect?: (server: ServerConfig) => void;
  onContextMenu?: (event: MouseEvent, server: ServerConfig) => void;
  onCreateInGroup?: (groupName: string | null) => void;
  onInspectServer?: (serverId: string) => void;
}

// 非响应式动作钩子，避免把回调函数包进 Vue Proxy
export const spatialHandlers: SpatialHandlers = {};

export function registerSpatialHandlers(next: SpatialHandlers) {
  Object.assign(spatialHandlers, next);
}

export function clearSpatialHandlers() {
  for (const key of Object.keys(spatialHandlers) as (keyof SpatialHandlers)[]) {
    delete spatialHandlers[key];
  }
}

export const useSpatialStore = defineStore("spatial", () => {
  const stageMode = ref<StageMode>("locked");
  const groups = shallowRef<GridGroup[]>([]);
  const connMap = shallowRef<Record<string, GridConnState>>({});
  const healthMap = shallowRef<Record<string, GridHealthInfo>>({});
  const selectedServerId = ref<string | null>(null);
  const highlightedServerId = ref<string | null>(null);
  const filterStatus = ref<StatusFilterKey>("all");
  const filterKeyword = ref("");
  const approvalCount = ref(0);
  const approvalServerNames = shallowRef<string[]>([]);
  const inspectorOpen = ref(false);
  const approvalsPortalOpen = ref(false);
  const approvalsDismissed = ref(false);
  const nexusAnchor = shallowRef<{ x: number; y: number; visible: boolean }>({ x: 0, y: 0, visible: false });
  const webglFallback = ref(false);
  const focusedGroupKey = ref<string | null>(null);
  const patrolCheckingId = ref<string | null>(null);
  const sceneResetToken = ref(0);

  const disconnectingIds = shallowRef<ReadonlySet<string>>(new Set());

  const connectedFiberCount = computed(() => {
    let count = 0;
    const map = connMap.value;
    const visibleIds = new Set<string>();
    for (const g of groups.value) {
      for (const s of g.servers) visibleIds.add(s.id);
    }
    for (const id of visibleIds) {
      if (map[id] === "connected") count++;
    }
    return count;
  });

  function mergeHealthMap(next: Record<string, GridHealthInfo>) {
    healthMap.value = { ...healthMap.value, ...next };
  }

  function resetFocus() {
    focusedGroupKey.value = null;
    sceneResetToken.value++;
  }

  function clearVaultData() {
    groups.value = [];
    connMap.value = {};
    healthMap.value = {};
    selectedServerId.value = null;
    highlightedServerId.value = null;
    filterStatus.value = "all";
    filterKeyword.value = "";
    approvalCount.value = 0;
    approvalServerNames.value = [];
    inspectorOpen.value = false;
    approvalsPortalOpen.value = false;
    approvalsDismissed.value = false;
    nexusAnchor.value = { x: 0, y: 0, visible: false };
    focusedGroupKey.value = null;
    patrolCheckingId.value = null;
    disconnectingIds.value = new Set();
    stageMode.value = "locked";
  }

  return {
    stageMode,
    groups,
    connMap,
    healthMap,
    selectedServerId,
    highlightedServerId,
    filterStatus,
    filterKeyword,
    approvalCount,
    approvalServerNames,
    inspectorOpen,
    approvalsPortalOpen,
    approvalsDismissed,
    nexusAnchor,
    webglFallback,
    focusedGroupKey,
    patrolCheckingId,
    sceneResetToken,
    disconnectingIds,
    connectedFiberCount,
    mergeHealthMap,
    resetFocus,
    clearVaultData,
  };
});
