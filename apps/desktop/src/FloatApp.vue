<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import PelicanHead from "./components/PelicanHead.vue";
import bellUrl from "./assets/bicycle-bell.wav";
import { api } from "./api";
import pelicanCallUrl from "./assets/pelican-call.wav";
import { activityLabel, useActivityStore, type ActivityItem } from "./stores/activity";

const activity = useActivityStore();
const historyOpen = ref(false);
const historyButton = ref<HTMLButtonElement | null>(null);
const backButton = ref<HTMLButtonElement | null>(null);
const pelicanAudio = ref<HTMLAudioElement | null>(null);
const vocalizing = ref(false);

const bellAudio = ref<HTMLAudioElement | null>(null);
const parked = ref(false);
const changingSize = ref(false);
const selectedId = ref<string | null>(null);
const seenFailures = ref(new Set<string>());
const now = ref(Date.now());
const deadlines = ref<number[]>([]);
const pending = computed(() => deadlines.value.filter(time => time > now.value));
const approvals = computed(() => pending.value.length);
const seconds = computed(() => Math.max(0, Math.ceil((Math.min(...pending.value) - now.value) / 1000)));
const answering = computed(() => approvals.value > 0);
const riding = computed(() => !answering.value && activity.runningCount > 0);
const recent = computed(() => activity.entries);
const failures = computed(() => recent.value.filter(item => item.ok === false && !seenFailures.value.has(item.id)));
const active = computed(() => activity.entries.find(item => item.running));
const nodding = ref(false);
const ringing = ref(false);
let nodTimer: number | undefined;
let moveTimer: number | undefined;
const unlisteners: UnlistenFn[] = [];
let disposed = false;
let approvalVersion = 0;
let timer: number | undefined;

watch(() => recent.value.find(item => item.ok === true)?.id, (id) => {
  if (!id) return;
  nodding.value = true;
  window.clearTimeout(nodTimer);
  nodTimer = window.setTimeout(() => { nodding.value = false; }, 650);
});
watch(() => activity.entries.map(item => item.id), ids => {
  for (const id of seenFailures.value) if (!ids.includes(id)) seenFailures.value.delete(id);
});

async function setParking(mode: "auto" | "park" | "restore") {
  if (changingSize.value || (parked.value && mode !== "restore")) return;
  window.clearTimeout(moveTimer);
  changingSize.value = true;
  try {
    parked.value = await api.floatParking(mode);
    if (parked.value) historyOpen.value = false;
  } catch {
    // 窗口系统不支持定位时，保留完整骑行与历史界面。
  } finally {
    changingSize.value = false;
  }
}

function moved() {
  if (parked.value || changingSize.value || historyOpen.value) return;
  window.clearTimeout(moveTimer);
  moveTimer = window.setTimeout(() => { void setParking("auto"); }, 350);
}

async function toggleHistory() {
  historyOpen.value = !historyOpen.value;
  selectedId.value = null;
  await nextTick();
  (historyOpen.value ? backButton.value : historyButton.value)?.focus();
}

async function showEntry(item: ActivityItem) {
  selectedId.value = item.id;
  historyOpen.value = true;
  if (item.ok === false) seenFailures.value.add(item.id);
  await nextTick();
  const row = document.getElementById("activity-" + item.id);
  row?.scrollIntoView({ block: "nearest" });
  row?.querySelector("summary")?.focus({ preventScroll: true });
}

function playBell() {
  if (!bellAudio.value) return;
  bellAudio.value.currentTime = 0;
  void bellAudio.value.play().catch(() => { ringing.value = false; });
}

const toolLabels: Record<string, string> = {
  exec_command: "单机命令", exec_batch: "批量命令", list_servers: "服务器列表",
  server_status: "服务器状态", list_files: "目录查询", read_file: "文件读取",
  write_file: "文件写入", append_file: "文件追加", upload_file: "文件上传",
  download_file: "文件下载", restore_file: "文件恢复", tail_log: "日志读取",
  log_search: "日志搜索", list_services: "服务查询", port_check: "端口检查",
  list_file_backups: "文件备份", get_call_status: "调用状态",
};
function toolLabel(item: ActivityItem) {
  return toolLabels[item.tool.replace(/^mcp_/, "")] ?? item.tool;
}

const marqueeText = computed(() => {
  if (answering.value) return `${approvals.value} 条待审批 · ${seconds.value} 秒`;
  if (active.value) return `${activity.runningCount > 1 ? activity.runningCount + " 项执行中 · " : ""}${active.value.server || "全局"} · ${toolLabel(active.value)}`;
  return "休息中";
});

async function refreshApprovals() {
  const version = ++approvalVersion;
  try {
    const pending = await api.approvalsPending();
    if (version === approvalVersion) {
      now.value = Date.now();
      deadlines.value = pending.map(item => Date.parse(item.expiresAt)).filter(Number.isFinite);
    }
  } catch {
    /* 主应用还没就绪 / 已退出：保持上一次的值 */
  }
}

function playPelicanCall() {
  const sound = pelicanAudio.value;
  if (!sound) return;
  sound.currentTime = 0;
  void sound.play().catch(() => { vocalizing.value = false; });
}

function openApp() {
  void api.showMainWindow().catch(() => {});
}

/** 打开主界面的审批中心 */
function openApprovals() {
  void api.showMainWindow("approvals").catch(() => {});
}

/** 隐藏整个悬浮窗（持久化）：托盘或设置页开关可再打开 */
function hideFloat() {
  void api.setFloatEnabled(false).catch(() => {});
}

function openMenu() {
  void api.floatContextMenu().catch(() => {});
}

onMounted(() => {
  void activity.init().catch(() => {});
  void Promise.allSettled([
    getCurrentWindow().onMoved(moved),
    listen("approvals-updated", refreshApprovals),
    listen<string>("float-menu", async ({ payload }) => {
      switch (payload) {
        case "open-main":
          openApp();
          break;
        case "hide":
          hideFloat();
          break;
        case "park":
          await setParking("park");
          break;
        case "history":
          if (parked.value) await setParking("restore");
          if (parked.value) break;
          if (!historyOpen.value) void toggleHistory();
          break;
      }
    }),
  ]).then((results) => {
    for (const result of results) {
      if (result.status !== "fulfilled") continue;
      if (disposed) result.value();
      else unlisteners.push(result.value);
    }
    if (!disposed) void refreshApprovals();
  });
  void refreshApprovals();
  let ticks = 0;
  timer = window.setInterval(() => {
    now.value = Date.now();
    if (++ticks % 2 === 0) void refreshApprovals();
  }, 1000);
});

onUnmounted(() => {
  disposed = true;
  approvalVersion++;
  window.clearInterval(timer);
  window.clearTimeout(moveTimer);
  window.clearTimeout(nodTimer);
  unlisteners.forEach((stop) => stop());
});
</script>

<template>
  <div class="float-root"
    :class="{ 'is-running': riding, 'is-busy': riding && activity.runningCount > 1, 'is-idle': !riding && !answering, 'is-nodding': nodding && !answering, 'is-parked': parked, 'is-urgent': answering && seconds <= 20, 'is-answering': answering, 'is-vocalizing': vocalizing }"
    @contextmenu.prevent
  >
    <audio ref="pelicanAudio" :src="pelicanCallUrl" preload="auto" hidden
      @playing="vocalizing = true" @ended="vocalizing = false" @pause="vocalizing = false"
    />
    <audio ref="bellAudio" :src="bellUrl" preload="auto" hidden
      @playing="ringing = true" @ended="ringing = false" @pause="ringing = false" />
    <button v-if="parked" class="parking-tab" type="button" aria-label="展开鹈鹕悬浮窗"
      title="展开鹈鹕悬浮窗" @click="setParking('restore')" @contextmenu.prevent.stop="openMenu">
      <svg viewBox="-16 -22 70 52" width="45" aria-hidden="true">
        <path d="M-13 30 Q-10 22 -9 10 L7 12 Q7 24 0 31" fill="#ffefd1" stroke="#283b40" stroke-width="2" />
        <path d="M-9 16 Q-2 20 5 16 L3 22 Q-2 23 -10 21Z" fill="#d6664f" />
        <PelicanHead :resting="!answering && !activity.runningCount" />
      </svg>
      <span v-if="approvals || failures.length || activity.runningCount" class="parking-count"
        :class="{ alert: approvals || failures.length }">{{ approvals ? '☎' : failures.length ? '!' : '•' }} {{ approvals || failures.length || activity.runningCount }}</span>
    </button>
    <section
      v-else-if="historyOpen"
      class="history"
      aria-label="近期 AI 活动"
      @keydown.esc.stop="toggleHistory"
      @contextmenu.prevent.stop="openMenu"
    >
      <header>
        <button ref="backButton" type="button" class="history-button" @click="toggleHistory">‹ 返回</button>
        <button v-if="approvals > 0" type="button" class="history-button" @click="openApprovals">
          {{ approvals }} 条待审批
        </button>
      </header>
      <div class="history-list">
        <p v-if="!activity.entries.length" class="history-empty">暂无 AI 调用</p>
        <details v-for="item in recent" :key="item.id" :id="'activity-' + item.id" :open="selectedId === item.id"
          @toggle="event => { if ((event.target as HTMLDetailsElement).open && item.ok === false) seenFailures.add(item.id); }">
          <summary>
            <span class="history-name" :title="`${item.server || '全局'} · ${item.tool}`">
              {{ item.server || "全局" }} · {{ item.tool }}
            </span>
            <span class="history-state">{{ activityLabel(item) }}</span>
          </summary>
          <pre v-if="item.detail" tabindex="0">{{ item.detail }}</pre>
          <p v-else class="history-empty">无调用详情</p>
        </details>
      </div>
    </section>
    <div
      v-else
      class="rider"
      title="拖动可移动位置 · 右键菜单"
      data-tauri-drag-region
      @contextmenu.prevent.stop="openMenu"
    >
      <button ref="historyButton" type="button" class="history-button history-open" title="近期 AI 活动" aria-label="近期 AI 活动" @click.stop="toggleHistory">◷</button>
      <!-- 多项并行时显示车尾速度线。 -->
      <span class="streaks" aria-hidden="true">
        <i /><i /><i />
      </span>
      <div class="bike-stage">
        <svg class="bike" width="180" height="98" viewBox="0 0 180 98" fill="none" aria-hidden="true">
          <ellipse cx="87" cy="95" rx="67" ry="2.2" fill="#172e32" opacity=".22" />
          <!-- 深胎、奶油色轮圈与反光片，在明暗桌面上都有轮廓。 -->
          <g v-for="cx in [46, 134]" :key="cx" :transform="`translate(${cx} 76)`">
            <g class="wheel" style="transform-box: fill-box; transform-origin: center">
              <circle r="18.8" stroke="#273e43" stroke-width="5.6" />
              <circle r="17.6" stroke="#f2dfb6" stroke-width="2.8" />
              <path d="M-16 0H16 M0 -16V16 M-11.5 -11.5L11.5 11.5 M-11.5 11.5L11.5 -11.5"
                stroke="#97a7a4" stroke-width="1.1" />
              <path class="reflector" d="M11 -12 L14 -9" stroke="#f8b755" stroke-width="2.6" stroke-linecap="round" />
              <circle r="2.7" fill="#567573" stroke="#273e43" stroke-width="1.4" />
            </g>
          </g>
          <g stroke-linejoin="round" stroke-linecap="round">
            <!-- 青瓷绿低跨车架和挡泥板 -->
            <path d="M24 69 Q32 48 55 55 M114 65 Q128 45 149 59" stroke="#243b3f" stroke-width="5.4" />
            <path d="M24 69 Q32 48 55 55 M114 65 Q128 45 149 59" stroke="#78ccba" stroke-width="2.8" />
            <path d="M46 76 L78 53 L90 76Z M90 76 Q107 73 117 51 L134 76 M78 53 L75 47"
              stroke="#263e42" stroke-width="6.4" />
            <path d="M46 76 L78 53 L90 76Z M90 76 Q107 73 117 51 L134 76 M78 53 L75 47"
              stroke="#53bbaa" stroke-width="3.5" />
            <path d="M114 57 L118 48 L127 45 H133" stroke="#263e42" stroke-width="4" />
            <path d="M115 55 L119 48 L127 45" stroke="#bfd1c6" stroke-width="1.8" />
            <path d="M68 49 Q68 46 74 46 L83 48 Q85 51 76 52Z" fill="#a96b43" stroke="#293c3f" stroke-width="1.8" />
            <!-- 后货架上的信件包与扣带 -->
            <path d="M28 52 H54 L46 74 M31 53 L46 74" stroke="#7f928c" stroke-width="2" />
            <path d="M28 38 L51 37 L54 51 L29 52Z" fill="#bd8354" stroke="#283b40" stroke-width="1.7" />
            <path d="M27 38 L51 36 L52 41 L41 45 L28 42Z" fill="#dfb37b" stroke="#283b40" stroke-width="1.4" />
            <path d="M38 38 L40 49" stroke="#835536" stroke-width="2.7" />
            <rect x="38.3" y="43" width="4" height="3" rx=".6" fill="#f6d188" stroke="#654e3e" stroke-width=".8" />
          </g>

          <!-- 牙盘 + 曲柄 + 脚踏板 + 鹈鹕的脚（整体顺时针，每圈 1.3s） -->
          <g class="crank" style="transform-box: view-box; transform-origin: 90px 76px">
            <circle cx="90" cy="76" r="7" stroke="#8d97a8" stroke-width="2.2" fill="none" />
            <line x1="90" y1="76" x2="90" y2="64" stroke="#8d97a8" stroke-width="2.6" stroke-linecap="round" />
            <line x1="90" y1="76" x2="90" y2="88" stroke="#8d97a8" stroke-width="2.6" stroke-linecap="round" />
            <!-- 上踏板一侧（远期腿，暗一点） -->
            <g class="pedal" style="transform-box: view-box; transform-origin: 90px 64px">
              <path class="riding-leg" d="M90 63 L90 32" stroke="#cf8517" stroke-width="2.3" stroke-linecap="round" />
              <path class="riding-leg" d="M85.8 62 Q90 59 94.2 62 L94.2 63.4 L85.8 63.4 Z" fill="#cf8517" />
              <rect x="84.5" y="63.2" width="11" height="3.4" rx="1.4" fill="#8d97a8" />
            </g>
            <!-- 下踏板一侧（近侧腿，亮一点） -->
            <g class="pedal" style="transform-box: view-box; transform-origin: 90px 88px">
              <path class="riding-leg" d="M90 87 L90 56" stroke="#f5a623" stroke-width="2.5" stroke-linecap="round" />
              <path class="riding-leg" d="M85.6 86 Q90 83 94.4 86 L94.4 87.4 L85.6 87.4 Z" fill="#f5a623" />
              <rect x="84.5" y="87.2" width="11" height="3.4" rx="1.4" fill="#8d97a8" />
            </g>
          </g>

          <path v-if="!riding" d="M91 79 L99 95 H104" stroke="#9aa9aa" stroke-width="2.3" stroke-linecap="round"/>
          <g v-if="!riding" class="parked-leg">
            <path d="M84 50 Q82 64 75 77 L72 93" stroke="#f5a623" stroke-width="2.8" stroke-linecap="round" />
            <path d="M70 93 Q76 91 80 94 L80 96 H70 Z" fill="#f5a623" />
          </g>

          <!-- 一体的后背、长颈和翘尾把骑手从车架上托起来。 -->
          <g class="rider-bob">
            <path d="M49 39 Q58 41 65 35 C75 26 84 29 92 27 Q102 24 103 14
              L115 20 C114 30 109 35 105 40 C103 50 94 56 82 56
              Q67 57 58 50 L61 48 Q52 47 47 42 L56 43Z"
              fill="#fff2d5" stroke="#283b40" stroke-width="1.9" stroke-linejoin="round" />
            <path d="M62 48 Q76 56 90 51 Q100 48 105 40 Q102 54 84 55 Q70 56 62 48Z" fill="#d5c9ae" />
            <g transform="translate(110 22)">
              <PelicanHead :resting="!riding && !answering" :calling="vocalizing" />
            </g>
            <g stroke="#703e36" stroke-width="1.1" stroke-linejoin="round">
              <path d="M96 30 Q89 26 80 22 L84 28 L78 29 Q87 34 96 33Z" fill="#de6e53" />
              <path d="M94 28 Q99 31 105 31 L103 36 Q97 37 91 32Z" fill="#ee8866" />
            </g>
            <g v-if="answering" class="phone-pose">
              <path d="M70 39 C83 34 94 42 101 33 L106 28 Q112 28 111 33 C108 45 94 52 80 49 Q73 48 69 44 Z"
                fill="#dfd3b9" stroke="#40514b" stroke-width="1.4" />
              <circle v-if="seconds <= 20" cx="99" cy="36" r="3" fill="#f5c279" stroke="#263342"/>
              <path d="M102 12 L107 14 Q109 15 108 17 L106 21 Q105 22 103 21 L101 20
                Q100 24 103 28 L105 26 Q107 25 108 27 L111 30 Q113 32 111 34 L107 36
                Q104 37 102 35 Q94 28 96 19 Q97 15 99 13 Q100 11 102 12 Z"
                fill="#46aaa1" stroke="#203d40" stroke-width="1.25" stroke-linejoin="round" />
              <path d="M109 8 Q114 11 114 16 M113 5 Q120 9 120 15" stroke="#f5c279"
                stroke-width="1.5" stroke-linecap="round" />
            </g>
            <g v-else class="wing" stroke-linejoin="round">
              <path d="M95 38 C90 31 80 34 74 38 Q66 43 57 42 Q59 47 66 48
                L62 49 Q70 53 78 50 Q89 50 95 42Z" fill="#e6d9bf" stroke="#384a46" stroke-width="1.5" />
              <path d="M66 46 Q75 47 81 42 M76 48 Q83 47 88 42" stroke="#b4a98f" stroke-width="1.3" stroke-linecap="round" />
            </g>
            <path v-if="vocalizing" d="M155 27 L161 24 M157 32 H164 M155 37 L161 40"
              stroke="#f5c279" stroke-width="1.5" stroke-linecap="round" />
          </g>
          <g :class="{ ringing }" class="bell-drawing">
            <path d="M123 44 Q123 36 129 38 Q133 39 132 44Z" fill="#f2bc5c" stroke="#35424c"/>
            <path d="M122 45 H133" stroke="#f7dea1" stroke-width="2"/>
          </g>
        </svg>
        <button type="button" class="bell-hit" aria-label="拨动车铃" title="拨动车铃" @click.stop="playBell" />
        <button v-if="failures.length && !answering" type="button" class="receipt"
          :title="failures[0].tool + ' · 未完成，点击查看回执'" :aria-label="'查看失败回执，共 ' + failures.length + ' 条'"
          @click.stop="showEntry(failures[0])">! {{ failures.length }}</button>
        <button type="button" class="pelican-call" aria-label="让鹈鹕叫一声"
          title="点击听鹈鹕叫声" @click.stop="playPelicanCall"
        />
      </div>

      <!-- 骑行时滚动；接电话时固定显示审批数量，整条路面就是进审批中心的入口。 -->
      <div class="road">
        <button
          v-if="answering"
          type="button"
          class="road-approval"
          :title="`${approvals} 条 AI 操作待审批，点击进入审批中心`"
          :aria-label="`${approvals} 条待审批，打开审批中心`"
          @click.stop="openApprovals"
        >
          <span>{{ marqueeText }}</span>
          <span class="road-approval-go" aria-hidden="true">›</span>
        </button>
        <button v-else-if="failures.length && !riding" type="button" class="road-approval receipt-link"
          @click.stop="showEntry(failures[0])">{{ toolLabel(failures[0]) }} · 未完成 ›</button>
        <span v-else>{{ marqueeText }}</span>
      </div>

      <div v-if="recent.length" class="tracks" aria-label="最近调用的车辙">
        <button v-for="item in recent.slice(0, 5)" :key="item.id" type="button" :class="{ failed: item.ok === false, running: item.running }"
          :title="toolLabel(item) + ' · ' + activityLabel(item)"
          :aria-label="'查看 ' + (item.server || '全局') + ' 的 ' + item.tool + ' 记录'" @click.stop="showEntry(item)">
          {{ item.running ? '•' : item.ok ? '✓' : '!' }}
        </button>
      </div>
      <button
        v-if="answering"
        type="button"
        class="badge"
        :aria-label="`${approvals} 条待审批，打开审批中心`"
        title="有 AI 审批待处理，点击进入审批中心"
        @click.stop="openApprovals"
      >
        {{ approvals }}
      </button>
    </div>
  </div>
</template>

<style scoped>
.float-root {
  height: 100%;
  padding: 4px 4px 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.history {
  min-height: 0;
  flex: 1;
  display: flex;
  flex-direction: column;
  background: #171c27;
  border: 1px solid #394357;
  border-radius: 8px;
  font-size: 11px;
}
.history header {
  display: flex;
  justify-content: space-between;
  padding: 3px 4px;
  border-bottom: 1px solid #394357;
}
.history-button {
  border: 0;
  border-radius: 4px;
  padding: 2px 5px;
  background: #222938;
  color: #f1f3f9;
  font: inherit;
  cursor: pointer;
}
.history-open {
  position: absolute;
  z-index: 1;
  top: 0;
  left: 0;
  font-size: 11px;
}
.history-list {
  overflow: auto;
  overscroll-behavior: contain;
}
.history-list summary {
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 4px;
  border-bottom: 1px solid #293244;
  cursor: pointer;
}
.history-list summary::before { content: "▸"; }
.history-list summary::-webkit-details-marker { display: none; }
.history-list details[open] > summary::before { content: "▾"; }
.history-name {
  flex: 1;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.history-state { color: #b9c8de; }
.history-list pre {
  margin: 0;
  padding: 4px 6px;
  max-height: 54px;
  overflow: auto;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  user-select: text;
}
.history-empty { margin: 4px 6px; }

.rider {
  min-height: 0;
  position: relative;
  width: 100%;
  flex: 1;
  display: flex;
  flex-direction: column;
  justify-content: flex-end;
  /* 整块是窗口拖动区：光标给「可抓取」的暗示 */
  cursor: grab;
  /* 动画周期集中在这里：悬停/执行中只改变量，所有元素同步变速 */
  --cycle: 1.3s;
  --road: 9s;
  --bob: 0.9s;
}
.is-busy .rider { --cycle: .64s; --road: 5s; --bob: .48s; }
.is-busy .rider-bob { transform-origin: 84px 48px; rotate: 4deg; }
/* 插画与路面可穿透鼠标事件，鹈鹕按钮与审批角标单独响应。 */
.bike-stage,
.rider .road,
.rider .streaks {
  pointer-events: none;
}

.bike-stage {
  position: relative;
  flex: none;
}

.pelican-call {
  position: absolute;
  top: 10%;
  left: 32%;
  width: 54%;
  height: 48%;
  border: 0;
  border-radius: 40%;
  background: transparent;
  color: inherit;
  cursor: pointer;
  pointer-events: auto;
}

.bike {
  width: 100%;
  height: auto;
  display: block;
  transition: filter 0.18s ease;
}
.float-root:not(.is-answering) .rider:hover .bike {
  filter: drop-shadow(0 1px 2px rgba(31, 65, 62, 0.45));
}

/* 车尾速度线：只有悬停时出现，往左飞出 */
.streaks {
  position: absolute;
  left: 2px;
  top: 34px;
  width: 64px;
  height: 34px;
  pointer-events: none;
  opacity: 0;
  transition: opacity 0.16s ease;
}
.is-busy .streaks {
  opacity: 1;
}
.streaks i {
  position: absolute;
  height: 2px;
  border-radius: 2px;
  background: linear-gradient(90deg, rgba(140, 200, 255, 0), rgba(170, 220, 255, 0.95));
  animation: streak 0.5s linear infinite;
}
.is-busy .streaks i {
  animation-duration: calc(var(--cycle) * 0.42);
}
.streaks i:nth-child(1) {
  top: 3px;
  width: 30px;
}
.streaks i:nth-child(2) {
  top: 14px;
  width: 50px;
  animation-delay: 0.12s;
}
.streaks i:nth-child(3) {
  top: 25px;
  width: 24px;
  animation-delay: 0.24s;
}
@keyframes streak {
  0% {
    transform: translateX(48px);
    opacity: 0;
  }
  25% {
    opacity: 0.95;
  }
  100% {
    transform: translateX(-26px);
    opacity: 0;
  }
}

/* 车轮与曲柄同一周期；有调用在执行时踩得更快 */
.wheel,
.crank,
.pedal {
  animation-duration: var(--cycle);
  animation-timing-function: linear;
  animation-iteration-count: infinite;
}
.wheel,
.crank {
  animation-name: spin;
}
/* 踏板反向转同样角度 → 脚始终水平，只是跟着曲柄绕圈 */
.pedal {
  animation-name: spin;
  animation-direction: reverse;
}
@keyframes spin {
  to {
    transform: rotate(360deg);
  }
}

/* 整体轻微上下起伏，像在发力 */
.rider-bob {
  animation: rider-bob var(--bob) ease-in-out infinite alternate;
}
@keyframes rider-bob {
  from {
    transform: translateY(0);
  }
  to {
    transform: translateY(-1.2px);
  }
}

.phone-pose {
  animation: lift-phone 180ms ease-out;
}
@keyframes lift-phone {
  from { opacity: 0; transform: translateY(5px); }
}

/* 路面：活动文字从右往左滚，正好从车轮下方经过 */
.road {
  position: relative;
  height: 20px;
  overflow: hidden;
  border-top: 1px solid rgba(255, 255, 255, 0.1);
  flex-shrink: 0;
}
.road > span {
  position: absolute;
  top: 50%;
  left: 0;
  white-space: nowrap;
  font-size: 11px;
  font-weight: 600;
  color: #dfe3ec;
  opacity: 0.9;
  animation: road-run var(--road) linear infinite;
}

/* 停车的路面提示本身就是按钮：点整条路面进审批中心 */
.road-approval {
  pointer-events: auto;
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 2px;
  width: 100%;
  margin: 0;
  padding: 0 4px;
  border: 0;
  background: transparent;
  color: #f5c279;
  font: inherit;
  font-size: 11px;
  font-weight: 600;
  line-height: 1;
  white-space: nowrap;
  cursor: pointer;
  transition: background-color 0.15s ease, color 0.15s ease;
}
.road-approval span:first-child {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}
.road-approval-go {
  flex: none;
  transition: transform 0.15s ease;
}
.road-approval:hover {
  background: rgba(245, 194, 121, 0.14);
  color: #ffd79c;
}
.road-approval:hover .road-approval-go {
  transform: translateX(2px);
}
.road-approval:focus-visible {
  outline: 1px solid #f5c279;
  outline-offset: -2px;
}
@keyframes road-run {
  0% {
    transform: translate(100vw, -50%);
  }
  100% {
    transform: translate(-100%, -50%);
  }
}

.badge {
  pointer-events: auto;
  position: absolute;
  top: 0;
  right: 0;
  min-width: 18px;
  height: 18px;
  padding: 0 5px;
  border: none;
  border-radius: 9px;
  background: #b84838;
  color: #fff;
  font-size: 11px;
  font-weight: 700;
  line-height: 18px;
  text-align: center;
  cursor: pointer;
  box-shadow: 0 0 0 1px #ffe5c3;
}

.is-answering .wheel,
.is-answering .crank,
.is-answering .pedal,
.is-answering .rider-bob,
.is-answering .streaks i {
  animation-play-state: paused;
}

.is-answering .riding-leg,
.is-answering .streaks {
  visibility: hidden;
}


.road { height: 16px; }
.bike-stage { min-height: 0; flex: 1; }
.bike { width: 100%; height: 100%; }
.history-open { width: 22px; height: 20px; top: 1px; font-size: 15px; line-height: 1; }
.is-idle :is(.wheel,.crank,.pedal,.streaks i),
.is-answering :is(.wheel,.crank,.pedal) { animation: none; }
/* 空闲不再完全静止：呼吸起伏复用骑行 bob 的位移，时长放慢约 4 倍 */
.is-idle .rider-bob { animation-duration: 3.4s; }
.is-idle .riding-leg { visibility: hidden; }
.is-idle .road > span { animation: none; left: 50%; transform: translate(-50%,-50%); }
.is-nodding .rider-bob { animation: nod .6s ease-in-out; transform-origin: 90px 48px; }
@keyframes nod { 50% { transform: rotate(4deg); } }
.is-idle .wing { transform-origin: 82px 40px; animation: preen 7s ease-in-out infinite; }
/* 7s 周期连摆两下，比原来 12s 一次的孤岛更连贯 */
@keyframes preen {
  0%, 38%, 53%, 66%, 100% { transform: rotate(0); }
  45%, 59% { transform: rotate(-12deg); }
}
/* 空闲时车轮停转，反光片靠缓慢明暗脉动保留一点活着的光 */
.is-idle .reflector { animation: reflect 2.8s ease-in-out infinite; }
@keyframes reflect { 0%, 100% { opacity: .35; } 50% { opacity: 1; } }
.is-urgent .road-approval { color: #ffabad; }
.bell-hit, .receipt { position: absolute; pointer-events: auto; z-index: 2; cursor: pointer; }
.bell-hit { left: 65%; top: 39%; width: 13%; height: 19%; background: transparent; border: 0; border-radius: 50%; }
.bell-drawing.ringing { transform-origin: 128px 45px; animation: ring .15s ease-in-out alternate 4; }
@keyframes ring { to { transform: rotate(14deg); } }
.receipt { top: 31%; left: 81%; background: #ffdb95; color: #402b16; font: bold 10px/14px var(--mono); border: 0; border-radius: 1px 4px 1px 1px; transform: rotate(9deg); }
.tracks { display: flex; align-items: center; justify-content: center; height: 13px; gap: 4px; }
.tracks button { width: 20px; height: 13px; border: 0; border-radius: 4px; background: #23372f; color: #aeecd0; font: bold 10px/12px var(--mono); padding: 0; cursor: pointer; }
.tracks .failed { background: #482d2f; color: #ffbcb8; }
.tracks .running { background: #233949; color: #9fd9ff; }
.float-root.is-parked { padding: 0; }
.parking-tab { height: 100%; position: relative; display: grid; place-items: center; padding: 0; background: #223b3d; border: 1px solid #779e92; border-radius: 11px; cursor: pointer; }
.parking-count { position: absolute; top: 1px; right: 2px; font: bold 10px var(--mono); color: #91e6d6; }
.parking-count.alert { color: #ffd18a; }
.parking-tab:has(.alert) svg { transform: translate(2px, -1px); }
@media (prefers-reduced-motion: reduce) {
  .wheel,
  .crank,
  .pedal,
  .rider-bob,
  .phone-pose,
  .is-idle .rider-bob,
  .is-idle .wing,
  .is-idle .reflector,
  .bell-drawing.ringing,
  .is-nodding .rider-bob,
  .road > span,
  .streaks i {
    animation: none;
  }
  .road > span {
    transform: translate(6px, -50%);
  }
  .road-approval,
  .road-approval-go {
    transition: none;
  }

}
</style>
