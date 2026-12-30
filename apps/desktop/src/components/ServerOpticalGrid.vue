<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { NIcon } from "naive-ui";
import { CheckmarkOutline, CopyOutline, FolderOpenOutline, SwapVerticalOutline, TerminalOutline } from "@vicons/ionicons5";
import type { ServerConfig } from "../api";
import { useActivityStore } from "../stores/activity";

export type GridConnState = "connected" | "error" | "disconnected" | "connecting";

export interface GridHealthInfo {
  highLoad: boolean;
  level: string;
  load: number | null;
  memory: number | null;
  disk: number | null;
}

export interface GridGroup {
  key: string;
  name: string;
  isUngrouped: boolean;
  servers: ServerConfig[];
}

const props = defineProps<{
  groups: GridGroup[];
  selectedId: string | null;
  connState: (id: string) => GridConnState;
  disconnectingIds: Set<string>;
  healthMap: Record<string, GridHealthInfo>;
  copied: { id: string; field: "name" | "host" } | null;
}>();

const emit = defineEmits<{
  select: [id: string];
  connect: [server: ServerConfig];
  disconnect: [server: ServerConfig];
  cancelConnect: [server: ServerConfig];
  exec: [server: ServerConfig];
  files: [server: ServerConfig];
  copy: [server: ServerConfig, field: "name" | "host"];
  contextmenu: [event: MouseEvent, server: ServerConfig];
}>();

const activity = useActivityStore();
const wrapRef = ref<HTMLElement | null>(null);
const wireSvgRef = ref<SVGSVGElement | null>(null);
const pulsedIds = ref(new Set<string>());
const rippleSeq = ref<Record<string, number>>({});

interface WireEntry {
  id: string;
  d: string;
  hot: boolean;
}
const wires = ref<WireEntry[]>([]);
const svgSize = ref({ width: 0, height: 0 });

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

const connLabels: Record<GridConnState, string> = {
  connected: "已连接",
  error: "连接异常",
  disconnected: "未连接",
  connecting: "连接中",
};

function isHighLoad(id: string): boolean {
  return props.connState(id) === "connected" && props.healthMap[id]?.highLoad === true;
}

function loadLabel(id: string): string {
  const h = props.healthMap[id];
  if (!h) return "";
  const parts: string[] = [];
  if (h.load != null) parts.push(`负载 ${h.load}%`);
  if (h.memory != null) parts.push(`内存 ${h.memory}%`);
  if (!parts.length && h.disk != null) parts.push(`根盘 ${h.disk}%`);
  return parts.join(" · ");
}

function serverLed(state: GridConnState, hot: boolean) {
  if (hot || state === "error") return "#ff5b73";
  if (state === "connected") return "#4fe3b8";
  if (state === "connecting") return "#68b8ff";
  return "#5f708d";
}

function serverStroke(state: GridConnState, hot: boolean) {
  if (hot || state === "error") return "#ff6e84";
  if (state === "connected" || state === "connecting") return "#68b8ff";
  return "#5f7596";
}

function recomputeWires() {
  const wrap = wrapRef.value;
  if (!wrap) return;
  const rect = wrap.getBoundingClientRect();
  svgSize.value = { width: Math.max(1, wrap.scrollWidth), height: Math.max(1, wrap.scrollHeight) };

  const sx = rect.width * 0.5;
  const sy = Math.max(rect.height, wrap.scrollHeight) - 2;
  const next: WireEntry[] = [];

  for (const group of props.groups) {
    for (const s of group.servers) {
      if (props.connState(s.id) !== "connected") continue;
      const el = wrap.querySelector(`[data-optical-id="${CSS.escape(s.id)}"]`) as HTMLElement | null;
      if (!el) continue;
      const cr = el.getBoundingClientRect();
      const tx = cr.left - rect.left + wrap.scrollLeft + cr.width * 0.5;
      const ty = cr.bottom - rect.top + wrap.scrollTop - 2;
      const dy = Math.max(36, Math.abs(sy - ty) * 0.45);
      const d = `M ${sx} ${sy} C ${sx} ${sy - dy}, ${tx} ${ty + dy * 0.5}, ${tx} ${ty}`;
      next.push({ id: s.id, d, hot: isHighLoad(s.id) });
    }
  }
  wires.value = next;
}

// ---------- 真实 MCP 脉冲粒子动画 ----------
interface Pulse {
  serverId: string;
  path: SVGPathElement;
  len: number;
  el: SVGGElement;
  start: number;
  duration: number;
  phase: "out" | "back";
}

const activePulses: Pulse[] = [];
let pulseRaf = 0;
const seenActivity = new Set<string>();

function animatePulses(now: number) {
  for (let i = activePulses.length - 1; i >= 0; i--) {
    const p = activePulses[i];
    const t = Math.min(1, (now - p.start) / p.duration);
    const eased = t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
    const ratio = p.phase === "out" ? eased : 1 - eased;
    const pt = p.path.getPointAtLength(ratio * p.len);
    p.el.setAttribute("transform", `translate(${pt.x}, ${pt.y})`);
    if (t >= 1) {
      if (p.phase === "out") {
        triggerRipple(p.serverId);
        p.phase = "back";
        p.start = now;
        p.duration = 520;
      } else {
        p.el.remove();
        activePulses.splice(i, 1);
      }
    }
  }
  if (activePulses.length > 0) {
    pulseRaf = window.requestAnimationFrame(animatePulses);
  } else {
    pulseRaf = 0;
  }
}

function triggerRipple(serverId: string) {
  pulsedIds.value = new Set([...pulsedIds.value, serverId]);
  rippleSeq.value = { ...rippleSeq.value, [serverId]: (rippleSeq.value[serverId] ?? 0) + 1 };
  window.setTimeout(() => {
    const copy = new Set(pulsedIds.value);
    copy.delete(serverId);
    pulsedIds.value = copy;
  }, 560);
}

function launchPulseForServer(serverId: string) {
  if (reducedMotion()) {
    triggerRipple(serverId);
    return;
  }
  const svg = wireSvgRef.value;
  if (!svg) return;
  const path = svg.querySelector(`path.wire-bg[data-wire-id="${CSS.escape(serverId)}"]`) as SVGPathElement | null;
  if (!path) {
    triggerRipple(serverId);
    return;
  }
  const len = path.getTotalLength();
  if (!Number.isFinite(len) || len <= 0) return;
  const ns = "http://www.w3.org/2000/svg";
  const color = isHighLoad(serverId) ? "#ff6880" : "#5ef2cb";

  const g = document.createElementNS(ns, "g");
  g.setAttribute("class", "pulse-dot");
  const halo = document.createElementNS(ns, "circle");
  halo.setAttribute("r", "8.5");
  halo.setAttribute("fill", color);
  halo.setAttribute("opacity", "0.32");
  const core = document.createElementNS(ns, "circle");
  core.setAttribute("r", "3.8");
  core.setAttribute("fill", "#ffffff");
  core.setAttribute("stroke", color);
  core.setAttribute("stroke-width", "1.8");
  g.appendChild(halo);
  g.appendChild(core);
  svg.appendChild(g);

  activePulses.push({
    serverId, path, len, el: g, start: performance.now(), duration: 640, phase: "out",
  });
  if (!pulseRaf) pulseRaf = window.requestAnimationFrame(animatePulses);
}

watch(
  () => activity.entries.map(e => `${e.id}:${e.running ? 1 : 0}:${e.manual ? 1 : 0}`).join("|"),
  () => {
    for (const entry of activity.entries) {
      if (entry.manual || !entry.running) continue;
      if (seenActivity.has(entry.id)) continue;
      seenActivity.add(entry.id);
      const targets: string[] = [];
      if (entry.serverId) {
        targets.push(entry.serverId);
      } else {
        for (const group of props.groups) {
          for (const s of group.servers) {
            if (entry.server && entry.server.includes(s.name)) targets.push(s.id);
          }
        }
      }
      if (!targets.length) {
        for (const group of props.groups) {
          for (const s of group.servers) {
            if (props.connState(s.id) === "connected") targets.push(s.id);
          }
        }
      }
      targets.forEach((id, idx) => window.setTimeout(() => launchPulseForServer(id), idx * 80));
    }
    if (seenActivity.size > 120) seenActivity.clear();
  },
);

function onCardMove(e: PointerEvent) {
  if (reducedMotion()) return;
  const el = e.currentTarget as HTMLElement;
  const r = el.getBoundingClientRect();
  const px = (e.clientX - r.left) / r.width;
  const py = (e.clientY - r.top) / r.height;
  el.style.setProperty("--mx", `${(px * 100).toFixed(1)}%`);
  el.style.setProperty("--my", `${(py * 100).toFixed(1)}%`);
  el.style.setProperty("--ry", `${((px - 0.5) * 9).toFixed(2)}deg`);
  el.style.setProperty("--rx", `${((0.5 - py) * 7).toFixed(2)}deg`);
}

function onCardLeave(e: PointerEvent) {
  const el = e.currentTarget as HTMLElement;
  el.style.setProperty("--ry", "0deg");
  el.style.setProperty("--rx", "0deg");
}

function onToggleSwitch(server: ServerConfig) {
  const state = props.connState(server.id);
  if (state === "connecting") emit("cancelConnect", server);
  else if (state === "connected") emit("disconnect", server);
  else emit("connect", server);
}

let resizeObs: ResizeObserver | null = null;
onMounted(() => {
  void nextTick(recomputeWires);
  if (wrapRef.value && typeof ResizeObserver !== "undefined") {
    resizeObs = new ResizeObserver(() => recomputeWires());
    resizeObs.observe(wrapRef.value);
  }
  window.addEventListener("resize", recomputeWires);
});

onBeforeUnmount(() => {
  resizeObs?.disconnect();
  window.removeEventListener("resize", recomputeWires);
  if (pulseRaf) window.cancelAnimationFrame(pulseRaf);
});

watch(
  () => [
    props.groups.map(g => `${g.key}:${g.servers.map(s => `${s.id}:${props.connState(s.id)}:${isHighLoad(s.id) ? 1 : 0}`).join(",")}`).join(";"),
  ],
  () => { void nextTick(recomputeWires); },
);
</script>

<template>
  <div ref="wrapRef" class="optical-grid-wrap" @scroll.passive="recomputeWires">
    <svg
      ref="wireSvgRef"
      class="optical-wires"
      :width="svgSize.width"
      :height="svgSize.height"
      aria-hidden="true"
    >
      <path
        v-for="wire in wires"
        :key="`bg-${wire.id}`"
        :data-wire-id="wire.id"
        :d="wire.d"
        class="wire-bg"
        :class="{ 'is-hot': wire.hot }"
      />
      <path
        v-for="wire in wires"
        :key="`flow-${wire.id}`"
        :d="wire.d"
        class="wire-flow"
        :class="{ 'is-hot': wire.hot }"
      />
    </svg>

    <div class="optical-groups">
      <section v-for="group in groups" :key="group.key" class="optical-group">
        <header class="group-header">
          <n-icon :component="FolderOpenOutline" size="15" />
          <span>{{ group.name }}</span>
          <small>{{ group.servers.length }} 台</small>
        </header>
        <div class="optical-grid">
          <article
            v-for="s in group.servers"
            :key="s.id"
            :data-optical-id="s.id"
            class="optical-card"
            :class="[
              `is-${connState(s.id)}`,
              {
                'is-selected': selectedId === s.id,
                'is-highload': isHighLoad(s.id),
                'is-pulsed': pulsedIds.has(s.id),
              },
            ]"
            tabindex="0"
            :aria-selected="selectedId === s.id"
            @click="emit('select', s.id)"
            @keydown.enter.self="emit('select', s.id)"
            @contextmenu.prevent="emit('contextmenu', $event, s)"
            @pointermove="onCardMove"
            @pointerleave="onCardLeave"
          >
            <div class="card-top">
              <div class="icon-stage">
                <div class="icon-aura" />
                <div v-if="rippleSeq[s.id]" :key="rippleSeq[s.id]" class="ripple-ring" />
                <svg width="42" height="42" viewBox="0 0 48 48" fill="none" aria-hidden="true">
                  <path
                    d="M10 11l14-5 14 5v25l-14 6-14-6V11z"
                    fill="rgba(10,20,38,0.9)"
                    :stroke="serverStroke(connState(s.id), isHighLoad(s.id))"
                    stroke-opacity="0.78"
                    stroke-width="1.35"
                  />
                  <path
                    d="M10 11l14 5 14-5"
                    :stroke="serverStroke(connState(s.id), isHighLoad(s.id))"
                    stroke-opacity="0.45"
                    stroke-width="1.1"
                  />
                  <line
                    x1="24" y1="16" x2="24" y2="42"
                    :stroke="serverStroke(connState(s.id), isHighLoad(s.id))"
                    stroke-opacity="0.32"
                    stroke-width="1.1"
                  />
                  <circle cx="15" cy="19" r="1.9" :fill="serverLed(connState(s.id), isHighLoad(s.id))" />
                  <circle cx="15" cy="26" r="1.9" :fill="serverLed(connState(s.id), isHighLoad(s.id))" />
                  <circle cx="15" cy="33" r="1.7" :fill="serverStroke(connState(s.id), isHighLoad(s.id))" fill-opacity="0.55" />
                  <line x1="28" y1="22" x2="34" y2="19.5" :stroke="serverStroke(connState(s.id), isHighLoad(s.id))" stroke-opacity="0.75" stroke-width="1.5" stroke-linecap="round" />
                  <line x1="28" y1="28" x2="34" y2="25.5" :stroke="serverStroke(connState(s.id), isHighLoad(s.id))" stroke-opacity="0.55" stroke-width="1.5" stroke-linecap="round" />
                </svg>
              </div>
              <span class="state-pill">
                <i class="pill-dot" />
                <span>{{ isHighLoad(s.id) ? "高负载告警" : connLabels[connState(s.id)] }}</span>
              </span>
            </div>

            <div class="card-info tree-identity">
              <div class="name-line">
                <span class="node-name" :title="s.name">{{ s.name }}</span>
                <button
                  type="button"
                  class="mini-copy"
                  :aria-label="`复制服务器名称 ${s.name}`"
                  @click.stop="emit('copy', s, 'name')"
                >
                  <n-icon :component="copied?.id === s.id && copied.field === 'name' ? CheckmarkOutline : CopyOutline" size="13" />
                </button>
              </div>
              <div class="ip-line">
                <code>{{ s.host }}:{{ s.port }}</code>
                <button
                  type="button"
                  class="mini-copy"
                  :aria-label="`复制 IP 地址 ${s.host}`"
                  @click.stop="emit('copy', s, 'host')"
                >
                  <n-icon :component="copied?.id === s.id && copied.field === 'host' ? CheckmarkOutline : CopyOutline" size="12" />
                </button>
              </div>
            </div>

            <div class="card-foot">
              <div class="foot-left">
                <span v-if="loadLabel(s.id)" class="load-text" :class="{ hot: isHighLoad(s.id) }">
                  {{ loadLabel(s.id) }}
                </span>
                <div v-else-if="connState(s.id) === 'connected'" class="quick-ops">
                  <button type="button" class="quick-op" title="执行命令" :aria-label="`在 ${s.name} 执行命令`" @click.stop="emit('exec', s)">
                    <n-icon :component="TerminalOutline" size="13" />命令
                  </button>
                  <button type="button" class="quick-op" title="文件传输" :aria-label="`${s.name} 文件传输`" @click.stop="emit('files', s)">
                    <n-icon :component="SwapVerticalOutline" size="13" />文件
                  </button>
                </div>
                <span v-else class="idle-hint">{{ connState(s.id) === 'connecting' ? '正在握手…' : '点击开关连接' }}</span>
              </div>
              <button
                type="button"
                class="conn-switch"
                role="switch"
                :disabled="disconnectingIds.has(s.id)"
                :aria-checked="connState(s.id) === 'connected' || connState(s.id) === 'connecting'"
                :aria-label="`${connState(s.id) === 'connected' ? '断开' : connState(s.id) === 'connecting' ? '取消连接' : '连接'} ${s.name}`"
                @click.stop="onToggleSwitch(s)"
              >
                <span class="thumb" />
              </button>
            </div>
          </article>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
.optical-grid-wrap {
  position: relative;
  flex: 1;
  min-width: 0;
  min-height: 0;
  overflow: auto;
  padding: 6px 4px 28px;
}

.optical-wires {
  position: absolute;
  top: 0;
  left: 0;
  pointer-events: none;
  z-index: 1;
}

.wire-bg {
  fill: none;
  stroke: rgba(104, 184, 255, 0.28);
  stroke-width: 1.5;
  stroke-linecap: round;
  transition: stroke 0.3s ease;
}

.wire-bg.is-hot {
  stroke: rgba(255, 91, 115, 0.50);
}

.wire-flow {
  fill: none;
  stroke: rgba(104, 184, 255, 0.62);
  stroke-width: 1.9;
  stroke-dasharray: 8 28;
  stroke-linecap: round;
  opacity: 0.72;
  animation: wire-flow 3.2s linear infinite;
}

.wire-flow.is-hot {
  stroke: rgba(255, 91, 115, 0.90);
  animation-duration: 1.5s;
}

@keyframes wire-flow {
  from { stroke-dashoffset: 36; }
  to { stroke-dashoffset: 0; }
}

.optical-groups {
  position: relative;
  z-index: 2;
  display: grid;
  gap: 20px;
}

.group-header {
  display: flex;
  align-items: center;
  gap: 7px;
  font-size: 13px;
  font-weight: 600;
  color: var(--emphasis);
  margin-bottom: 10px;
  padding-inline: 2px;
}

.group-header small {
  color: var(--muted);
  font-weight: 400;
  font-size: 12px;
}

.optical-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(236px, 1fr));
  gap: 16px;
}

.optical-card {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 15px 16px 13px;
  border-radius: 16px;
  background: linear-gradient(155deg, rgba(16, 27, 49, 0.86), rgba(9, 16, 30, 0.92));
  border: 1px solid rgba(120, 189, 255, 0.19);
  box-shadow: 0 18px 36px -22px rgba(0, 0, 0, 0.85), inset 0 1px 0 rgba(186, 224, 255, 0.12);
  transform-style: preserve-3d;
  transform: perspective(900px) rotateX(var(--rx, 0deg)) rotateY(var(--ry, 0deg));
  transition: transform 160ms ease-out, border-color 240ms ease, box-shadow 260ms ease;
  cursor: pointer;
  overflow: hidden;
  outline: none;
}

.optical-card::before {
  content: "";
  position: absolute;
  inset: 0;
  pointer-events: none;
  background: radial-gradient(210px circle at var(--mx, 50%) var(--my, 28%), rgba(186, 224, 255, 0.12), transparent 64%);
  opacity: 0;
  transition: opacity 220ms ease;
}

.optical-card:hover::before { opacity: 1; }

.optical-card::after {
  content: "";
  position: absolute;
  left: 16%;
  right: 16%;
  top: 0;
  height: 1px;
  background: linear-gradient(90deg, transparent, var(--glass-highlight), transparent);
  opacity: 0.72;
}

.optical-card:focus-visible {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}

.optical-card.is-selected {
  border-color: rgba(104, 184, 255, 0.65);
  box-shadow: 0 0 0 1px rgba(104, 184, 255, 0.35), 0 22px 42px -20px rgba(0, 0, 0, 0.88), 0 0 24px -8px var(--glow-accent);
}

.optical-card.is-connected {
  border-color: rgba(104, 184, 255, 0.42);
  animation: optical-breath 3.6s ease-in-out infinite;
}

.optical-card.is-highload,
.optical-card.is-error {
  border-color: rgba(255, 91, 115, 0.72);
  animation: optical-danger 1.35s ease-in-out infinite;
}

.optical-card.is-pulsed {
  box-shadow: 0 0 0 1px rgba(79, 227, 184, 0.85), 0 0 26px -4px rgba(79, 227, 184, 0.45), 0 18px 36px -22px rgba(0, 0, 0, 0.88) !important;
}

@keyframes optical-breath {
  0%, 100% {
    box-shadow: 0 18px 36px -22px rgba(0, 0, 0, 0.85), 0 0 14px -8px rgba(104, 184, 255, 0.36);
  }
  50% {
    box-shadow: 0 18px 36px -22px rgba(0, 0, 0, 0.85), 0 0 26px -4px rgba(104, 184, 255, 0.58);
  }
}

@keyframes optical-danger {
  0%, 100% {
    box-shadow: 0 18px 36px -22px rgba(0, 0, 0, 0.85), 0 0 16px -4px rgba(255, 91, 115, 0.42), inset 0 0 20px -12px rgba(255, 91, 115, 0.32);
  }
  50% {
    box-shadow: 0 18px 36px -22px rgba(0, 0, 0, 0.85), 0 0 34px 1px rgba(255, 91, 115, 0.72), inset 0 0 28px -8px rgba(255, 91, 115, 0.48);
  }
}

.card-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}

.icon-stage {
  position: relative;
  width: 52px;
  height: 52px;
  display: grid;
  place-items: center;
  flex: none;
}

.icon-aura {
  position: absolute;
  inset: 1px;
  border-radius: 14px;
  border: 1px solid rgba(120, 189, 255, 0.14);
  pointer-events: none;
  transition: all 0.3s ease;
}

.is-connected .icon-aura {
  border-color: rgba(104, 184, 255, 0.58);
  box-shadow: 0 0 16px rgba(104, 184, 255, 0.46), inset 0 0 12px rgba(104, 184, 255, 0.24);
  animation: aura-shimmer 2.8s ease-in-out infinite;
}

.is-highload .icon-aura,
.is-error .icon-aura {
  border-color: rgba(255, 110, 130, 0.92);
  box-shadow: 0 0 22px rgba(255, 91, 115, 0.78), inset 0 0 14px rgba(255, 91, 115, 0.42);
  animation: aura-danger 1.1s ease-in-out infinite;
}

@keyframes aura-shimmer {
  0%, 100% { opacity: 0.72; transform: scale(0.98); }
  50% { opacity: 1; transform: scale(1.04); }
}

@keyframes aura-danger {
  0%, 100% { opacity: 0.75; transform: scale(0.98); }
  50% { opacity: 1; transform: scale(1.07); }
}

.ripple-ring {
  position: absolute;
  inset: 0;
  border-radius: 16px;
  border: 2px solid #4fe3b8;
  pointer-events: none;
  animation: ring-burst 680ms ease-out forwards;
}

@keyframes ring-burst {
  0% { opacity: 0.95; transform: scale(0.9); }
  100% { opacity: 0; transform: scale(1.7); }
}

.state-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 3px 9px;
  border-radius: 999px;
  font-size: 11px;
  white-space: nowrap;
  background: rgba(255, 255, 255, 0.05);
  color: var(--muted);
  border: 1px solid rgba(255, 255, 255, 0.1);
}

.pill-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: #6c7d99;
}

.is-connected .state-pill {
  color: var(--success);
  background: rgba(79, 227, 184, 0.12);
  border-color: rgba(79, 227, 184, 0.4);
}
.is-connected .pill-dot {
  background: var(--success);
  box-shadow: 0 0 8px var(--success);
}

.is-connecting .state-pill {
  color: var(--accent);
  background: rgba(104, 184, 255, 0.14);
  border-color: rgba(104, 184, 255, 0.42);
}
.is-connecting .pill-dot { background: var(--accent); }

.is-highload .state-pill,
.is-error .state-pill {
  color: #ffd0d7;
  background: rgba(255, 91, 115, 0.2);
  border-color: rgba(255, 91, 115, 0.62);
}
.is-highload .pill-dot,
.is-error .pill-dot {
  background: #ff5b73;
  box-shadow: 0 0 9px #ff5b73;
}

.card-info { display: grid; gap: 3px; min-width: 0; }
.name-line, .ip-line { display: flex; align-items: center; gap: 5px; min-width: 0; }
.node-name {
  font-size: 14px;
  font-weight: 600;
  color: var(--text);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ip-line code {
  font-size: 12px;
  color: var(--muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.mini-copy {
  appearance: none;
  border: 0;
  background: transparent;
  color: var(--muted);
  padding: 2px;
  border-radius: 4px;
  display: inline-grid;
  place-items: center;
  opacity: 0;
  cursor: pointer;
  flex: none;
  transition: opacity 140ms ease, color 140ms ease;
}
.optical-card:hover .mini-copy,
.optical-card:focus-within .mini-copy { opacity: 0.85; }
.mini-copy:hover { opacity: 1; color: var(--accent); }

.card-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-top: 10px;
  border-top: 1px solid rgba(120, 189, 255, 0.12);
}
.foot-left { min-width: 0; display: flex; align-items: center; gap: 6px; }
.load-text { font: 11px/1.2 var(--mono); color: var(--muted); white-space: nowrap; }
.load-text.hot { color: #ff98a7; font-weight: 600; }
.idle-hint { font-size: 11px; color: var(--muted); white-space: nowrap; }
.quick-ops { display: flex; gap: 4px; }
.quick-op {
  appearance: none;
  border: 1px solid rgba(120, 189, 255, 0.22);
  background: rgba(104, 184, 255, 0.08);
  color: var(--emphasis);
  border-radius: 6px;
  padding: 2px 7px;
  font-size: 11px;
  display: inline-flex;
  align-items: center;
  gap: 3px;
  cursor: pointer;
}
.quick-op:hover { color: var(--text); border-color: var(--accent); background: var(--accent-soft); }

.conn-switch {
  position: relative;
  width: 40px;
  height: 22px;
  border-radius: 999px;
  border: 1px solid rgba(186, 224, 255, 0.2);
  background: rgba(7, 13, 25, 0.72);
  cursor: pointer;
  padding: 0;
  flex: none;
  transition: background 220ms ease, border-color 220ms ease;
}
.conn-switch .thumb {
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: #9eb2cf;
  box-shadow: 0 2px 5px rgba(0, 0, 0, 0.45);
  transition: transform 220ms cubic-bezier(0.22, 1, 0.36, 1), background 220ms ease, box-shadow 220ms ease;
}
.conn-switch[aria-checked="true"] {
  background: rgba(104, 184, 255, 0.22);
  border-color: rgba(104, 184, 255, 0.65);
}
.conn-switch[aria-checked="true"] .thumb {
  transform: translateX(18px);
  background: var(--success);
  box-shadow: 0 0 10px var(--success);
}
.conn-switch:disabled { opacity: 0.5; cursor: not-allowed; }

@media (prefers-reduced-motion: reduce) {
  .optical-card, .icon-aura, .wire-flow, .ripple-ring {
    animation: none !important;
    transition: none !important;
  }
}
</style>
