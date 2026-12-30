<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from "vue";
import { NIcon } from "naive-ui";
import { AddOutline, ChevronBackOutline, ChevronForwardOutline, FolderOpenOutline, SparklesOutline } from "@vicons/ionicons5";
import type { ServerConfig } from "../api";
import { useActivityStore } from "../stores/activity";
import { spatialHandlers, useSpatialStore } from "../stores/spatial";
import type { ProjectedFrame, PulseSignal, ServerRoomScene } from "../engine/serverRoomScene";
import type { GridConnState } from "./ServerOpticalGrid.vue";

const props = defineProps<{
  unlocked: boolean;
  page: string;
  approvalCount: number;
}>();
const emit = defineEmits<{ toggleApprovals: [] }>();

const spatial = useSpatialStore();
const activity = useActivityStore();

const stageRef = ref<HTMLElement | null>(null);
const canvasRef = ref<HTMLCanvasElement | null>(null);
const nexusLabelRef = ref<HTMLElement | null>(null);
const scene = shallowRef<ServerRoomScene | null>(null);
const pelicanActive = ref(false);

// 直接维护 DOM 引用 Map 与样式缓存，避免每帧触发 Vue 整树响应式更新或冗余样式写入
const rackElMap = new Map<string, HTMLElement>();
const bladeElMap = new Map<string, HTMLElement>();
const rackStyleCache = new Map<string, string>();
const bladeStyleCache = new Map<string, string>();
let lastNexusStyle = "";
let unmounted = false;
let contextLostTimer: number | undefined;
let perfLite = false;

function snapHalf(v: number): number {
  return Math.round(v * 2) / 2;
}

function syncLiteFxClass() {
  document.documentElement.classList.toggle("is-lite-fx", perfLite || spatial.webglFallback);
}

function setRackRef(key: string, el: unknown) {
  if (el instanceof HTMLElement) rackElMap.set(key, el);
  else rackElMap.delete(key);
}

function setBladeRef(serverId: string, el: unknown) {
  if (el instanceof HTMLElement) bladeElMap.set(serverId, el);
  else bladeElMap.delete(serverId);
}

const MAX_BLADES_PER_RACK = 6;

interface RenderRack {
  key: string;
  name: string;
  sourceGroupName: string | null;
  isEmpty: boolean;
  count: number;
  servers: ServerConfig[];
}

// 锁屏状态下强制为空，绝不泄露任何服务器名称/IP/分组数量
const renderRacks = computed<RenderRack[]>(() => {
  if (!props.unlocked || spatial.stageMode !== "interactive" || spatial.webglFallback) return [];
  const out: RenderRack[] = [];
  for (const g of spatial.groups) {
    const sourceGroupName = g.isUngrouped ? null : g.name;
    if (g.servers.length <= MAX_BLADES_PER_RACK) {
      out.push({
        key: g.key,
        name: g.name,
        sourceGroupName,
        isEmpty: g.servers.length === 0,
        count: g.servers.length,
        servers: g.servers,
      });
    } else {
      for (let i = 0; i < g.servers.length; i += MAX_BLADES_PER_RACK) {
        const chunk = g.servers.slice(i, i + MAX_BLADES_PER_RACK);
        const part = Math.floor(i / MAX_BLADES_PER_RACK) + 1;
        out.push({
          key: `${g.key}#${part}`,
          name: `${g.name} #${part}`,
          sourceGroupName,
          isEmpty: false,
          count: chunk.length,
          servers: chunk,
        });
      }
    }
  }
  return out;
});

interface RenderBlade {
  server: ServerConfig;
  rackKey: string;
}

const renderBlades = computed<RenderBlade[]>(() =>
  renderRacks.value.flatMap((r) => r.servers.map((server) => ({ server, rackKey: r.key }))),
);

const focusedRack = computed<RenderRack | null>(() => {
  if (!spatial.focusedGroupKey) return null;
  return renderRacks.value.find((r) => r.key === spatial.focusedGroupKey) ?? null;
});

function stepFocusedRack(delta: number) {
  const list = renderRacks.value;
  if (!list.length) return;
  const idx = list.findIndex((r) => r.key === spatial.focusedGroupKey);
  const next = list[(idx + delta + list.length) % list.length];
  spatial.focusedGroupKey = next.key;
}

function exitRackFocus() {
  spatial.focusedGroupKey = null;
}

function findServerById(id: string): ServerConfig | null {
  for (const g of spatial.groups) {
    for (const s of g.servers) {
      if (s.id === id) return s;
    }
  }
  return null;
}

// 计算当前活跃或最近 2.5s 完成的 MCP 脉冲信号
const recentPulses = ref<Map<string, { tone: "mcp" | "warn" | "danger"; until: number }>>(new Map());
let pulseSweepTimer: number | undefined;

function resolveServerIdByName(name: string): string | null {
  if (!name) return null;
  for (const g of spatial.groups) {
    for (const s of g.servers) {
      if (s.name === name) return s.id;
    }
  }
  return null;
}

const activePulses = computed<PulseSignal[]>(() => {
  if (!props.unlocked) return [];
  const map = new Map<string, PulseSignal>();
  for (const entry of activity.entries) {
    if (!entry.running) continue;
    const serverId = entry.serverId || resolveServerIdByName(entry.server);
    if (!serverId) continue;
    const stages = activity.stages[entry.id] ?? [];
    const lastStage = stages[stages.length - 1];
    const tone: PulseSignal["tone"] = lastStage?.status === "blocked" || lastStage?.status === "failed"
      ? "danger"
      : lastStage?.stage === "approval" || lastStage?.status === "warn"
        ? "warn"
        : "mcp";
    map.set(serverId, { serverId, tone, active: true });
  }
  const now = Date.now();
  for (const [serverId, info] of recentPulses.value.entries()) {
    if (info.until > now && !map.has(serverId)) {
      map.set(serverId, { serverId, tone: info.tone, active: true });
    }
  }
  return [...map.values()];
});

const pulsingIds = computed(() => new Set(activePulses.value.map((p) => p.serverId)));
const isAnyPulsing = computed(() => activePulses.value.length > 0);

const approvalServerIds = computed(() => {
  if (!props.unlocked || !spatial.approvalServerNames.length) return [];
  const out: string[] = [];
  for (const name of spatial.approvalServerNames) {
    const id = resolveServerIdByName(name);
    if (id) out.push(id);
  }
  return out;
});

watch(
  () => activity.entries.map((e) => `${e.id}:${e.running}:${e.ok}`).join("|"),
  () => {
    const now = Date.now();
    const next = new Map(recentPulses.value);
    for (const [id, info] of next.entries()) {
      if (info.until <= now) next.delete(id);
    }
    for (const entry of activity.entries.slice(0, 6)) {
      const serverId = entry.serverId || resolveServerIdByName(entry.server);
      if (!serverId) continue;
      if (!entry.running && now - Date.parse(entry.ts) < 2800) {
        const tone: "mcp" | "warn" | "danger" = entry.ok === false ? "danger" : "mcp";
        next.set(serverId, { tone, until: now + 2600 });
      }
    }
    recentPulses.value = next;
    if (next.size && !pulseSweepTimer) {
      pulseSweepTimer = window.setTimeout(() => {
        pulseSweepTimer = undefined;
        const t = Date.now();
        const cleaned = new Map<string, { tone: "mcp" | "warn" | "danger"; until: number }>();
        for (const [k, v] of recentPulses.value.entries()) {
          if (v.until > t) cleaned.set(k, v);
        }
        recentPulses.value = cleaned;
      }, 2700);
    }
  },
);

function bladeConn(id: string): GridConnState {
  return spatial.connMap[id] ?? "disconnected";
}

function bladeHighLoad(id: string): boolean {
  return bladeConn(id) === "connected" && spatial.healthMap[id]?.highLoad === true;
}

function bladeSwitchChecked(id: string): boolean {
  const s = bladeConn(id);
  return s === "connected" || s === "connecting";
}

function onRackLabelClick(rack: RenderRack) {
  spatial.focusedGroupKey = spatial.focusedGroupKey === rack.key ? null : rack.key;
}

function onCreateInRack(rack: RenderRack) {
  spatialHandlers.onCreateInGroup?.(rack.sourceGroupName);
}

function onBladeSelect(server: ServerConfig, rackKey?: string) {
  if (rackKey) spatial.focusedGroupKey = rackKey;
  spatialHandlers.onSelect?.(server.id);
}

function onBladeToggle(server: ServerConfig) {
  const s = bladeConn(server.id);
  if (s === "connecting") spatialHandlers.onCancelConnect?.(server);
  else if (s === "connected") spatialHandlers.onDisconnect?.(server);
  else spatialHandlers.onConnect?.(server);
}

function onBladeContext(e: MouseEvent, server: ServerConfig) {
  e.preventDefault();
  spatialHandlers.onContextMenu?.(e, server);
}

function onBladeKeydown(e: KeyboardEvent, idx: number) {
  const list = renderBlades.value;
  if (!list.length) return;
  if (e.key === "ArrowDown" || e.key === "ArrowRight") {
    e.preventDefault();
    const next = list[(idx + 1) % list.length];
    spatial.focusedGroupKey = next.rackKey;
    spatialHandlers.onSelect?.(next.server.id);
    bladeElMap.get(next.server.id)?.focus({ preventScroll: true });
  } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
    e.preventDefault();
    const prev = list[(idx - 1 + list.length) % list.length];
    spatial.focusedGroupKey = prev.rackKey;
    spatialHandlers.onSelect?.(prev.server.id);
    bladeElMap.get(prev.server.id)?.focus({ preventScroll: true });
  }
}

function onStageKeydown(e: KeyboardEvent) {
  if (e.key !== "Escape" || !spatial.focusedGroupKey || !props.unlocked || spatial.stageMode !== "interactive") return;
  if (document.querySelector('[role="dialog"], [aria-modal="true"]')) return;
  spatial.focusedGroupKey = null;
}

function applyProjectedFrame(frame: ProjectedFrame) {
  const prevAnchor = spatial.nexusAnchor;
  const nextVisible = props.unlocked && !spatial.webglFallback && props.page === "servers" && frame.nexus.visible;
  if (
    prevAnchor.visible !== nextVisible
    || Math.hypot(frame.nexus.coreX - prevAnchor.x, frame.nexus.coreY - prevAnchor.y) > 1.5
  ) {
    spatial.nexusAnchor = {
      x: frame.nexus.coreX,
      y: frame.nexus.coreY,
      visible: nextVisible,
    };
  }

  if (nexusLabelRef.value) {
    const el = nexusLabelRef.value;
    const key = frame.nexus.visible
      ? `1|${snapHalf(frame.nexus.x)}|${snapHalf(frame.nexus.y)}|${frame.nexus.scale.toFixed(3)}`
      : "0";
    if (key !== lastNexusStyle) {
      lastNexusStyle = key;
      if (frame.nexus.visible) {
        el.style.opacity = "1";
        el.style.transform = `translate3d(${snapHalf(frame.nexus.x)}px, ${snapHalf(frame.nexus.y)}px, 0) translate(-50%, 0) scale(${frame.nexus.scale.toFixed(3)})`;
      } else {
        el.style.opacity = "0";
      }
    }
  }

  // 巡查鹈鹕不显示头顶文字说明气泡，仅同步轻量活跃标记供状态属性使用
  if (pelicanActive.value !== frame.pelican.visible) {
    pelicanActive.value = frame.pelican.visible;
  }

  if (!frame.staticChanged) return;

  for (const r of frame.racks) {
    const el = rackElMap.get(r.key);
    if (!el) continue;
    const rx = snapHalf(r.x);
    const ry = snapHalf(r.y);
    const sc = r.scale.toFixed(3);
    const key = r.visible ? `1|${rx}|${ry}|${sc}|${r.zIndex}` : "0";
    if (rackStyleCache.get(r.key) === key) continue;
    rackStyleCache.set(r.key, key);
    if (r.visible) {
      el.style.opacity = "1";
      el.style.pointerEvents = "auto";
      el.style.zIndex = String(r.zIndex);
      el.style.transform = `translate3d(${rx}px, ${ry}px, 0) translate(-50%, -50%) scale(${sc})`;
    } else {
      el.style.opacity = "0";
      el.style.pointerEvents = "none";
    }
  }

  for (const b of frame.blades) {
    const el = bladeElMap.get(b.serverId);
    if (!el) continue;
    const bx = snapHalf(b.x);
    const by = snapHalf(b.y);
    const bw = snapHalf(b.width);
    const bh = snapHalf(b.height);
    const yaw = b.yawDeg.toFixed(1);
    const key = b.visible ? `1|${b.opacity}|${b.zIndex}|${bx}|${by}|${bw}|${bh}|${yaw}` : "0";
    if (bladeStyleCache.get(b.serverId) === key) continue;
    bladeStyleCache.set(b.serverId, key);
    if (b.visible) {
      el.style.opacity = String(b.opacity);
      el.style.zIndex = String(b.zIndex);
      el.style.width = `${bw}px`;
      el.style.height = `${bh}px`;
      el.style.transform = `translate3d(${bx}px, ${by}px, 0) translate(-50%, -50%) perspective(720px) rotateY(${yaw}deg)`;
      el.style.pointerEvents = b.opacity > 0.25 ? "auto" : "none";
    } else {
      el.style.opacity = "0";
      el.style.pointerEvents = "none";
    }
  }
}

function pushSnapshot() {
  scene.value?.updateSnapshot({
    mode: props.unlocked ? spatial.stageMode : "locked",
    groups: props.unlocked ? spatial.groups : [],
    connMap: props.unlocked ? spatial.connMap : {},
    healthMap: props.unlocked ? spatial.healthMap : {},
    selectedId: props.unlocked ? spatial.selectedServerId : null,
    highlightedId: props.unlocked ? spatial.highlightedServerId : null,
    approvalCount: props.unlocked ? props.approvalCount : 0,
    approvalServerIds: approvalServerIds.value,
    pulses: activePulses.value,
    focusedGroupKey: props.unlocked ? spatial.focusedGroupKey : null,
    patrolCheckingId: props.unlocked ? spatial.patrolCheckingId : null,
    inspectorOpen: spatial.inspectorOpen,
  });
}

const stageModeAttr = computed(() => (props.unlocked ? spatial.stageMode : "locked"));

watch(
  [
    () => props.unlocked,
    () => spatial.stageMode,
    () => spatial.groups,
    () => spatial.connMap,
    () => spatial.healthMap,
    () => spatial.selectedServerId,
    () => spatial.highlightedServerId,
    () => props.approvalCount,
    approvalServerIds,
    activePulses,
    () => spatial.focusedGroupKey,
    () => spatial.patrolCheckingId,
    () => spatial.inspectorOpen,
  ],
  async () => {
    await nextTick();
    pushSnapshot();
  },
  { deep: false },
);

watch(
  () => spatial.sceneResetToken,
  () => { scene.value?.resetCamera(); },
);

const nexusStatusLabel = computed(() => {
  if (props.approvalCount > 0) return `待审批 ${props.approvalCount}`;
  if (isAnyPulsing.value) return "MCP 脉冲中";
  return "";
});

const nexusAriaLabel = computed(() => (
  props.approvalCount > 0
    ? `AI 核心中枢，${props.approvalCount} 条待审批，点击处理审批`
    : "AI 核心中枢，点击查看审批与长期授权"
));

const showDockedNexus = computed(() =>
  props.unlocked && props.page === "servers" && (spatial.webglFallback || spatial.stageMode !== "interactive"),
);

function onNexusClick() {
  if (!props.unlocked || props.page !== "servers") return;
  emit("toggleApprovals");
}

onMounted(async () => {
  unmounted = false;
  window.addEventListener("keydown", onStageKeydown);
  const stage = stageRef.value;
  const canvas = canvasRef.value;
  if (!stage || !canvas) return;
  try {
    const { ServerRoomScene: SceneCtor } = await import("../engine/serverRoomScene");
    if (unmounted) return;
    const engine = new SceneCtor({
      canvas,
      container: stage,
      onProjected: applyProjectedFrame,
      onSelectBlade: (id, rackKey) => {
        spatial.focusedGroupKey = rackKey;
        spatialHandlers.onSelect?.(id);
      },
      onToggleBlade: (id) => {
        const srv = findServerById(id);
        if (srv) onBladeToggle(srv);
      },
      onFocusRack: (rackKey) => {
        spatial.focusedGroupKey = rackKey;
      },
      onClearFocus: () => {
        spatial.focusedGroupKey = null;
      },
      onClickNexus: onNexusClick,
      onClickPelican: (serverId, rackKey) => {
        spatial.focusedGroupKey = rackKey;
        spatialHandlers.onSelect?.(serverId);
      },
      onContextLost: () => {
        if (contextLostTimer) window.clearTimeout(contextLostTimer);
        contextLostTimer = window.setTimeout(() => {
          contextLostTimer = undefined;
          if (!unmounted) {
            spatial.webglFallback = true;
            syncLiteFxClass();
          }
        }, 2500);
      },
      onContextRestored: () => {
        if (contextLostTimer) {
          window.clearTimeout(contextLostTimer);
          contextLostTimer = undefined;
        }
        if (!unmounted) {
          spatial.webglFallback = false;
          syncLiteFxClass();
        }
      },
    });
    scene.value = engine;
    perfLite = engine.perfTier === "lite";
    spatial.webglFallback = false;
    syncLiteFxClass();
    await nextTick();
    if (!unmounted) pushSnapshot();
  } catch {
    if (unmounted) return;
    // WebGL 不可用（例如极老显卡或受限 WebKitGTK）时自动启用 2D 降级背景 + 光学网格
    spatial.webglFallback = true;
    syncLiteFxClass();
  }
});

onBeforeUnmount(() => {
  unmounted = true;
  if (contextLostTimer) {
    window.clearTimeout(contextLostTimer);
    contextLostTimer = undefined;
  }
  window.removeEventListener("keydown", onStageKeydown);
  if (pulseSweepTimer) window.clearTimeout(pulseSweepTimer);
  scene.value?.dispose();
  scene.value = null;
  rackElMap.clear();
  bladeElMap.clear();
  rackStyleCache.clear();
  bladeStyleCache.clear();
  lastNexusStyle = "";
  pelicanActive.value = false;
  document.documentElement.classList.remove("is-lite-fx");
});
</script>

<template>
  <div
    ref="stageRef"
    class="server-room-stage"
    :class="{
      'is-interactive': unlocked && spatial.stageMode === 'interactive',
      'is-ambient': unlocked && spatial.stageMode === 'ambient',
      'is-locked': !unlocked || spatial.stageMode === 'locked',
      'is-fallback': spatial.webglFallback,
    }"
    :data-stage-mode="stageModeAttr"
    :data-focused-rack="unlocked && spatial.stageMode === 'interactive' ? (spatial.focusedGroupKey ?? '') : ''"
    :data-pelican-patrol="unlocked && spatial.stageMode === 'interactive' && !spatial.webglFallback && pelicanActive ? 'active' : 'off'"
    :data-connected-fibers="unlocked ? spatial.connectedFiberCount : 0"
    :data-pulsing="isAnyPulsing ? 'true' : 'false'"
    :data-renderer="spatial.webglFallback ? 'fallback' : 'webgl'"
    :aria-hidden="!unlocked || spatial.stageMode !== 'interactive'"
  >
    <div class="room-backdrop" aria-hidden="true" />
    <div v-if="spatial.webglFallback" class="room-fallback-grid" aria-hidden="true" />
    <canvas v-else ref="canvasRef" class="room-canvas" />

    <!-- 中央 AI 核心中枢标签（3D 投影态 & 列表/降级停靠态均可点击弹出审批窗） -->
    <button
      v-if="unlocked && !spatial.webglFallback && !showDockedNexus"
      ref="nexusLabelRef"
      type="button"
      class="nexus-plaque"
      :class="{
        'is-warn': approvalCount > 0,
        'is-calling': approvalCount > 0 && !spatial.approvalsPortalOpen,
        'is-pulsing': isAnyPulsing,
        'is-ambient': spatial.stageMode !== 'interactive',
      }"
      :disabled="spatial.stageMode !== 'interactive' || page !== 'servers'"
      :aria-label="nexusAriaLabel"
      :aria-expanded="spatial.approvalsPortalOpen"
      :aria-hidden="spatial.stageMode !== 'interactive'"
      @click.stop="onNexusClick"
    >
      <n-icon :component="SparklesOutline" size="13" class="nexus-icon" />
      <span>AI 核心中枢</span>
      <em v-if="nexusStatusLabel" class="nexus-badge">{{ nexusStatusLabel }}</em>
    </button>
    <Teleport to="body">
      <button
        v-if="showDockedNexus"
        type="button"
        class="nexus-plaque is-docked"
        :class="{
          'is-warn': approvalCount > 0,
          'is-calling': approvalCount > 0 && !spatial.approvalsPortalOpen,
          'is-pulsing': isAnyPulsing,
        }"
        :aria-label="nexusAriaLabel"
        :aria-expanded="spatial.approvalsPortalOpen"
        @click.stop="onNexusClick"
      >
        <n-icon :component="SparklesOutline" size="13" class="nexus-icon" />
        <span>AI 核心中枢</span>
        <em v-if="nexusStatusLabel" class="nexus-badge">{{ nexusStatusLabel }}</em>
      </button>
    </Teleport>

    <!-- 交互态 3D→2D 投影层：机柜顶部铭牌 + 刀片面板（含连接开关） -->
    <div
      v-if="unlocked && spatial.stageMode === 'interactive' && !spatial.webglFallback"
      class="room-overlay"
      role="region"
      aria-label="3D 机房服务器机柜"
    >
      <!-- 机柜分组铭牌 -->
      <div
        v-for="rack in renderRacks"
        :key="rack.key"
        :ref="(el) => setRackRef(rack.key, el)"
        class="rack-plaque"
        :class="{
          'is-empty': rack.isEmpty,
          'is-focused': spatial.focusedGroupKey === rack.key,
        }"
      >
        <button
          type="button"
          class="rack-plaque-btn"
          :title="spatial.focusedGroupKey === rack.key ? '点击恢复全景视角' : `聚焦「${rack.name}」机柜`"
          @click.stop="onRackLabelClick(rack)"
        >
          <n-icon :component="FolderOpenOutline" size="14" class="rack-icon" />
          <span class="rack-name">{{ rack.name }}</span>
          <span class="rack-count">{{ rack.count }}台</span>
        </button>
        <button
          v-if="rack.isEmpty"
          type="button"
          class="rack-add-btn"
          :aria-label="`向「${rack.name}」新增服务器`"
          title="向该分组新增服务器"
          @click.stop="onCreateInRack(rack)"
        >
          <n-icon :component="AddOutline" size="13" />
        </button>
      </div>

      <!-- 刀片机身透明无障碍热区（视觉标签已原生贴合在 3D 刀片表面，此处仅承载键盘/读屏/自动化语义） -->
      <div
        v-for="({ server, rackKey }, idx) in renderBlades"
        :key="server.id"
        :ref="(el) => setBladeRef(server.id, el)"
        role="button"
        tabindex="0"
        class="blade-plate"
        :class="[
          `s-${bladeConn(server.id)}`,
          {
            'is-pulled': spatial.selectedServerId === server.id || spatial.highlightedServerId === server.id,
            'is-hot': bladeHighLoad(server.id),
            'is-pulsed': pulsingIds.has(server.id),
          },
        ]"
        :data-server-id="server.id"
        :data-rack-key="rackKey"
        :aria-label="`${server.name}，${server.host}:${server.port}`"
        :aria-pressed="spatial.selectedServerId === server.id"
        @click.stop="onBladeSelect(server, rackKey)"
        @contextmenu="onBladeContext($event, server)"
        @keydown.enter.prevent="onBladeSelect(server, rackKey)"
        @keydown.space.prevent="onBladeSelect(server, rackKey)"
        @keydown="onBladeKeydown($event, idx)"
      >
        <span class="tree-identity blade-identity" :title="`${server.name}  ${server.host}:${server.port}`">
          <span class="blade-name">{{ server.name }}</span>
          <span class="blade-addr">{{ server.host }}:{{ server.port }}</span>
        </span>
        <button
          type="button"
          role="switch"
          class="blade-switch"
          :aria-checked="bladeSwitchChecked(server.id)"
          :aria-label="bladeSwitchChecked(server.id) ? `断开 ${server.name}` : `连接 ${server.name}`"
          :title="bladeConn(server.id) === 'connected' ? '点击断开 SSH' : bladeConn(server.id) === 'connecting' ? '点击取消连接' : '点击建立 SSH 连接'"
          :disabled="spatial.disconnectingIds.has(server.id)"
          @pointerdown.stop
          @click.stop="onBladeToggle(server)"
        />
      </div>

      <!-- 聚焦机架快捷切换与「返回全景」浮条 -->
      <div v-if="focusedRack" class="rack-focus-bar" role="toolbar" aria-label="机架视角控制">
        <button
          v-if="renderRacks.length > 1"
          type="button"
          class="focus-nav-btn"
          aria-label="上一台机架"
          title="上一台机架"
          @click.stop="stepFocusedRack(-1)"
        >
          <n-icon :component="ChevronBackOutline" size="14" />
        </button>
        <span class="focus-rack-label">
          <n-icon :component="FolderOpenOutline" size="14" class="rack-icon" />
          <strong>{{ focusedRack.name }}</strong>
          <small>{{ focusedRack.count }}台</small>
        </span>
        <button
          v-if="renderRacks.length > 1"
          type="button"
          class="focus-nav-btn"
          aria-label="下一台机架"
          title="下一台机架"
          @click.stop="stepFocusedRack(1)"
        >
          <n-icon :component="ChevronForwardOutline" size="14" />
        </button>
        <span class="focus-divider" aria-hidden="true" />
        <button type="button" class="focus-exit-btn" @click.stop="exitRackFocus">返回全景</button>
      </div>
    </div>

    <!-- 非交互态背景轻微景深遮罩，保障上层悬浮表格与表单高对比度 -->
    <div v-if="!unlocked || spatial.stageMode !== 'interactive'" class="room-dim-veil" aria-hidden="true" />
  </div>
</template>

<style scoped>
.server-room-stage {
  position: fixed;
  inset: 0;
  z-index: 0;
  overflow: hidden;
  pointer-events: none;
  background: #040811;
}
.server-room-stage.is-interactive .room-canvas {
  pointer-events: auto;
  cursor: grab;
}
.server-room-stage.is-interactive .room-canvas:active {
  cursor: grabbing;
}

.room-backdrop {
  position: absolute;
  inset: 0;
  background:
    radial-gradient(ellipse 68% 58% at 50% 48%, rgba(28, 74, 130, 0.24) 0%, rgba(8, 17, 34, 0.08) 54%, rgba(3, 6, 13, 0) 100%),
    radial-gradient(ellipse 46% 36% at 18% 82%, rgba(20, 60, 108, 0.14) 0%, transparent 70%),
    linear-gradient(180deg, #060c18 0%, #040811 58%, #060c17 100%);
  pointer-events: none;
}

.room-fallback-grid {
  position: absolute;
  inset: 0;
  background-image:
    linear-gradient(rgba(104, 184, 255, 0.07) 1px, transparent 1px),
    linear-gradient(90deg, rgba(104, 184, 255, 0.07) 1px, transparent 1px);
  background-size: 46px 46px;
  mask-image: radial-gradient(ellipse 80% 72% at 50% 52%, black 22%, transparent 82%);
  opacity: 0.7;
  pointer-events: none;
}

.room-canvas {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  display: block;
  pointer-events: none;
}

.room-dim-veil {
  position: absolute;
  inset: 0;
  background: radial-gradient(ellipse 84% 78% at 50% 48%, rgba(4, 9, 18, 0.42), rgba(3, 6, 13, 0.68));
  pointer-events: none;
  transition: opacity 260ms ease;
}

.room-overlay {
  position: absolute;
  inset: 0;
  pointer-events: none;
  overflow: hidden;
}

/* AI 核心中枢标签（支持点击呼出审批与长期授权） */
.nexus-plaque {
  position: absolute;
  top: 0;
  left: 0;
  z-index: 205;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 12px;
  border-radius: 999px;
  background: rgba(12, 24, 42, 0.8);
  border: 1px solid rgba(108, 203, 255, 0.52);
  box-shadow: 0 0 22px -6px rgba(92, 225, 255, 0.55), inset 0 1px 0 rgba(210, 245, 255, 0.28);
  backdrop-filter: blur(14px);
  -webkit-backdrop-filter: blur(14px);
  color: #e6f6ff;
  font-family: inherit;
  font-size: 12px;
  font-weight: 600;
  letter-spacing: 0.3px;
  white-space: nowrap;
  pointer-events: auto;
  cursor: pointer;
  will-change: transform, opacity;
  transition: opacity 200ms ease, border-color 220ms ease, box-shadow 220ms ease, background 160ms ease;
}
.nexus-plaque:hover:not(:disabled) {
  background: rgba(20, 40, 68, 0.9);
  border-color: rgba(142, 226, 255, 0.92);
}
.nexus-plaque:focus-visible {
  outline: 2px solid rgba(142, 226, 255, 0.95);
  outline-offset: 2px;
}
.nexus-plaque.is-ambient,
.nexus-plaque:disabled {
  pointer-events: none;
  cursor: default;
  opacity: 0.55 !important;
}
.nexus-plaque.is-docked {
  position: fixed;
  top: auto;
  left: 50%;
  bottom: 52px;
  transform: translateX(-50%);
  z-index: 210;
  opacity: 1;
}
.nexus-plaque.is-warn {
  border-color: rgba(255, 190, 92, 0.88);
  box-shadow: 0 0 26px -5px rgba(255, 190, 92, 0.72), inset 0 1px 0 rgba(255, 232, 188, 0.35);
  color: #ffe7bf;
}
.nexus-plaque.is-warn:hover:not(:disabled) {
  background: rgba(56, 36, 14, 0.9);
  border-color: rgba(255, 212, 134, 0.98);
}
.nexus-plaque.is-calling {
  animation: nexus-call 1.8s ease-in-out infinite;
}
@keyframes nexus-call {
  0%, 100% { box-shadow: 0 0 22px -4px rgba(255, 190, 92, 0.65), 0 0 0 0 rgba(255, 190, 92, 0.45); }
  50% { box-shadow: 0 0 32px -2px rgba(255, 190, 92, 0.9), 0 0 0 6px rgba(255, 190, 92, 0); }
}
@media (prefers-reduced-motion: reduce) {
  .nexus-plaque.is-calling { animation: none; }
}
.nexus-plaque.is-pulsing {
  border-color: rgba(165, 243, 252, 0.9);
  box-shadow: 0 0 28px -4px rgba(92, 225, 255, 0.78);
}
.nexus-icon {
  color: #7ee8ff;
}
.nexus-plaque.is-warn .nexus-icon {
  color: #ffbe5c;
}
.nexus-badge {
  font-style: normal;
  font-size: 11px;
  font-weight: 600;
  padding: 1px 6px;
  border-radius: 999px;
  background: rgba(92, 225, 255, 0.18);
  color: #a5f3fc;
}
.nexus-plaque.is-warn .nexus-badge {
  background: rgba(255, 190, 92, 0.2);
  color: #ffd38c;
}

/* 机柜顶部悬浮分组铭牌 */
.rack-plaque {
  position: absolute;
  top: 0;
  left: 0;
  display: inline-flex;
  align-items: center;
  gap: 4px;
  pointer-events: auto;
  will-change: transform, opacity;
  transition: opacity 180ms ease;
}
.rack-plaque-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 12px;
  border-radius: 9px;
  border: 1px solid rgba(132, 196, 255, 0.34);
  background: rgba(14, 26, 44, 0.76);
  backdrop-filter: blur(16px);
  -webkit-backdrop-filter: blur(16px);
  box-shadow: 0 8px 20px -10px rgba(0, 0, 0, 0.8), 0 0 18px -8px rgba(92, 200, 255, 0.42), inset 0 1px 0 rgba(210, 240, 255, 0.2);
  color: #e6f1ff;
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  white-space: nowrap;
  transition: border-color 160ms ease, background 160ms ease;
}
.rack-plaque-btn:hover,
.rack-plaque.is-focused .rack-plaque-btn {
  border-color: rgba(108, 203, 255, 0.78);
  background: rgba(22, 42, 70, 0.88);
}
.rack-icon {
  color: #7cc4ff;
}
.rack-count {
  font-family: var(--mono);
  font-size: 11px;
  font-weight: 500;
  color: #9bb6d6;
}
.rack-plaque.is-empty .rack-plaque-btn {
  opacity: 0.76;
  border-color: rgba(148, 178, 214, 0.24);
}
.rack-add-btn {
  width: 24px;
  height: 24px;
  border-radius: 7px;
  display: grid;
  place-items: center;
  border: 1px solid rgba(108, 203, 255, 0.42);
  background: rgba(16, 34, 58, 0.82);
  color: #8dd6ff;
  cursor: pointer;
}
.rack-add-btn:hover {
  background: rgba(108, 203, 255, 0.24);
  color: #f0f9ff;
}

/* 刀片机身透明无障碍热区：视觉完全由 3D 刀片贴纸承担，仅保留精确点击、读屏、键盘焦点环 */
.blade-plate {
  position: absolute;
  top: 0;
  left: 0;
  display: block;
  border-radius: 6px;
  border: 1px solid transparent;
  background: transparent;
  cursor: pointer;
  pointer-events: auto;
  will-change: transform, opacity;
  outline: none;
}
.blade-plate:focus-visible {
  border-color: rgba(114, 214, 255, 0.92);
  box-shadow: 0 0 0 2px rgba(92, 200, 255, 0.42);
}

.blade-identity {
  position: absolute;
  inset: 0 24% 0 0;
  display: flex;
  flex-direction: column;
  justify-content: center;
  opacity: 0;
  overflow: hidden;
  pointer-events: none;
  white-space: nowrap;
}

/* 透明覆盖 3D 标签右侧物理拨动开关区域（u ∈ [0.76, 0.98]） */
.blade-switch {
  position: absolute;
  top: 12%;
  right: 2%;
  width: 22%;
  height: 76%;
  padding: 0;
  border: 0;
  border-radius: 999px;
  background: transparent;
  cursor: pointer;
}
.blade-switch:focus-visible {
  outline: 2px solid rgba(132, 224, 255, 0.95);
  outline-offset: 1px;
}
.blade-switch:disabled {
  cursor: wait;
}

/* 聚焦机架快捷切换与「返回全景」浮条 */
.rack-focus-bar {
  position: fixed;
  left: 50%;
  bottom: 52px;
  transform: translateX(-50%);
  z-index: 220;
  display: inline-flex;
  align-items: center;
  gap: 8px;
  padding: 5px 8px;
  border-radius: 999px;
  border: 1px solid rgba(124, 206, 255, 0.42);
  background: rgba(11, 22, 38, 0.82);
  backdrop-filter: blur(18px);
  -webkit-backdrop-filter: blur(18px);
  box-shadow: 0 12px 30px -14px rgba(0, 0, 0, 0.9), 0 0 22px -8px rgba(92, 200, 255, 0.45), inset 0 1px 0 rgba(210, 240, 255, 0.2);
  pointer-events: auto;
  white-space: nowrap;
}
.focus-nav-btn {
  width: 26px;
  height: 26px;
  display: grid;
  place-items: center;
  border: 1px solid rgba(148, 197, 255, 0.2);
  border-radius: 999px;
  background: rgba(19, 35, 58, 0.72);
  color: #cfe6ff;
  cursor: pointer;
  transition: background 150ms ease, border-color 150ms ease;
}
.focus-nav-btn:hover {
  border-color: rgba(114, 208, 255, 0.72);
  background: rgba(34, 64, 102, 0.88);
  color: #f4fbff;
}
.focus-rack-label {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding-inline: 4px;
  font-size: 12.5px;
  color: #eef6ff;
}
.focus-rack-label strong { font-weight: 600; }
.focus-rack-label small {
  font-family: var(--mono);
  font-size: 11px;
  color: #9bb6d6;
}
.focus-divider {
  width: 1px;
  height: 16px;
  background: rgba(148, 197, 255, 0.22);
}
.focus-exit-btn {
  height: 26px;
  padding: 0 11px;
  border-radius: 999px;
  border: 1px solid rgba(114, 208, 255, 0.56);
  background: linear-gradient(135deg, rgba(64, 166, 245, 0.3), rgba(28, 92, 158, 0.32));
  color: #e6f6ff;
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  transition: background 150ms ease, border-color 150ms ease;
}
.focus-exit-btn:hover {
  background: linear-gradient(135deg, rgba(84, 184, 255, 0.44), rgba(38, 114, 192, 0.42));
  border-color: rgba(154, 226, 255, 0.9);
}
</style>
