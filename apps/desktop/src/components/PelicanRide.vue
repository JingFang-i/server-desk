<script setup lang="ts">
import { computed, useId } from "vue";
import PelicanCargo from "./PelicanCargo.vue";
import PelicanHead from "./PelicanHead.vue";
import HarborScene from "./HarborScene.vue";

export type PelicanTask =
  | "idle" | "locked" | "connect" | "connected" | "terminal"
  | "upload" | "download" | "observe" | "success" | "failure" | "interrupted";

const props = defineProps<{
  task?: PelicanTask;
  riding: boolean;
  busy: boolean;
  answering: boolean;
  urgent: boolean;
  nodding: boolean;
  vocalizing: boolean;
  ringing: boolean;
  compact?: boolean;
  greeting?: boolean;
}>();

// 审批插队时先放下手上的工具，接完电话再按最新状态还原。
const job = computed(() => props.answering ? "idle" : props.task ?? "idle");
const coast = "coast-" + useId();
</script>

<template>
  <svg class="ride" :data-task="job"
    :class="{ riding, busy, nodding: nodding && !answering, resting: !riding && !answering, greeting }"
    :viewBox="compact ? '36 -3 150 108' : '0 0 216 104'"
    :preserveAspectRatio="compact ? 'xMidYMid meet' : 'xMidYMax slice'" fill="none" aria-hidden="true">
    <!-- 小窗只裁掉港口两侧的留白，停车、接电话和出发都保留完整车架。 -->
    <g v-if="!compact && (riding || answering)" class="arrival">
      <defs>
        <clipPath :id="coast">
          <path d="M4 83Q-2 58 21 48Q18 21 53 23Q78 -6 118 8Q151 -4 175 24Q207 20 208 56Q226 90 196 98Q119 107 33 99Q9 99 4 83Z" />
        </clipPath>
      </defs>
      <g :clip-path="`url(#${coast})`"><HarborScene :task="job" :riding="riding" :answering="answering" /></g>
    </g>
    <g transform="translate(24 4) scale(.93)">
      <slot />
      <g v-if="busy" class="streaks" stroke="#d7f7ff" stroke-linecap="round" stroke-width="1.5">
        <path d="M7 40h13M-4 47h23M7 54h7" />
      </g>
      <ellipse cx="87" cy="95" rx="67" ry="2.2" fill="#061128" opacity=".48" />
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
        <!-- 湖蓝色低跨车架和挡泥板 -->
        <path d="M24 69 Q32 48 55 55 M114 65 Q128 45 149 59" stroke="#243b3f" stroke-width="5.4" />
        <path d="M24 69 Q32 48 55 55 M114 65 Q128 45 149 59" stroke="#80caff" stroke-width="2.8" />
        <path d="M46 76 L78 53 L90 76Z M90 76 Q107 73 117 51 L134 76 M78 53 L75 47"
          stroke="#263e42" stroke-width="6.4" />
        <path d="M46 76 L78 53 L90 76Z M90 76 Q107 73 117 51 L134 76 M78 53 L75 47"
          stroke="#409feb" stroke-width="3.5" />
        <path d="M114 57 L118 48 L127 45 H133" stroke="#263e42" stroke-width="4" />
        <path d="M115 55 L119 48 L127 45" stroke="#bfd1c6" stroke-width="1.8" />
        <path d="M68 49 Q68 46 74 46 L83 48 Q85 51 76 52Z" fill="#a96b43" stroke="#293c3f" stroke-width="1.8" />
        <!-- 载物架与后轮共用支点。 -->
        <path d="M28 52 H54 L46 74 M31 53 L46 74" stroke="#7f928c" stroke-width="2" />
        <PelicanCargo class="cargo-drawing" :task="job" />
      </g>

      <!-- 牙盘 + 曲柄 + 脚踏板 + 鹈鹕的脚（脚踏板反向补偿，保持脚掌水平） -->
      <g class="crank" style="transform-box: view-box; transform-origin: 90px 76px">
        <circle cx="90" cy="76" r="7" stroke="#8d97a8" stroke-width="2.2" fill="none" />
        <line x1="90" y1="76" x2="90" y2="64" stroke="#8d97a8" stroke-width="2.6" stroke-linecap="round" />
        <line x1="90" y1="76" x2="90" y2="88" stroke="#8d97a8" stroke-width="2.6" stroke-linecap="round" />
        <!-- 上踏板一侧（远侧腿，暗一点） -->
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
          <PelicanHead :task="job" :resting="!riding && !answering && (!compact || job === 'locked')"
            :calling="vocalizing || (compact && answering)" />
        </g>
        <g class="scarf" stroke="#703e36" stroke-width="1.1" stroke-linejoin="round">
          <path d="M96 30 Q89 26 80 22 L84 28 L78 29 Q87 34 96 33Z" fill="#de6e53" />
          <path d="M94 28 Q99 31 105 31 L103 36 Q97 37 91 32Z" fill="#ee8866" />
        </g>
        <g v-if="answering" class="phone-pose">
          <path d="M70 39 C83 34 94 42 101 33 L106 28 Q112 28 111 33 C108 45 94 52 80 49 Q73 48 69 44 Z"
            fill="#dfd3b9" stroke="#40514b" stroke-width="1.4" />
          <circle v-if="urgent" cx="99" cy="36" r="3" fill="#f5c279" stroke="#263342"/>
          <path d="M102 12 L107 14 Q109 15 108 17 L106 21 Q105 22 103 21 L101 20
            Q100 24 103 28 L105 26 Q107 25 108 27 L111 30 Q113 32 111 34 L107 36
            Q104 37 102 35 Q94 28 96 19 Q97 15 99 13 Q100 11 102 12 Z"
            fill="#46aaa1" stroke="#203d40" stroke-width="1.25" stroke-linejoin="round" />
          <path d="M109 8 Q114 11 114 16 M113 5 Q120 9 120 15" stroke="#f5c279"
            stroke-width="1.5" stroke-linecap="round" />
        </g>
        <g v-else-if="job === 'success'" class="salute" stroke-linejoin="round">
          <path d="M92 40 Q89 32 79 32 C73 31 68 26 65 18 Q61 25 65 31
            L60 27 Q58 37 69 43 Q79 52 90 46Z" fill="#fff2d5" stroke="#384a46" stroke-width="1.6" />
          <path d="M67 34Q72 40 81 40 M70 40Q75 44 80 44" stroke="#c5b899" stroke-width="1.5" stroke-linecap="round" />
        </g>
        <g v-else class="wing" stroke-linejoin="round">
          <path d="M95 38 C90 31 80 34 74 38 Q66 43 57 42 Q59 47 66 48
            L62 49 Q70 53 78 50 Q89 50 95 42Z" fill="#e6d9bf" stroke="#384a46" stroke-width="1.5" />
          <path d="M66 46 Q75 47 81 42 M76 48 Q83 47 88 42" stroke="#b4a98f" stroke-width="1.3" stroke-linecap="round" />
        </g>
        <path v-if="vocalizing" d="M155 27 L161 24 M157 32 H164 M155 37 L161 40"
          stroke="#f5c279" stroke-width="1.5" stroke-linecap="round" />
      </g>
      <g v-if="job === 'success'" class="spark" fill="#ffe391">
        <path d="M51 13l1.5 5L57 20l-4.5 1.5L51 27l-1.5-5.5L45 20l4.5-2Z M72 7l1 3 3 1-3 1-1 3-1-3-3-1 3-1Z"/>
      </g>
      <path v-else-if="job === 'failure' || job === 'interrupted'" class="surprise" d="M88 18l-7-1 M90 13l-6-5 M95 10l-1-5"
        stroke="#ffbf83" stroke-width="2.6" stroke-linecap="round" />
      <g :class="{ ringing }" class="bell-drawing">
        <path d="M123 44 Q123 36 129 38 Q133 39 132 44Z" fill="#f2bc5c" stroke="#35424c"/>
        <path d="M122 45 H133" stroke="#f7dea1" stroke-width="2"/>
        <path v-if="ringing" d="M120 40q0-4 4-6m9 0q4 2 4 6" stroke="#ffea92" stroke-width="2" stroke-linecap="round" />
      </g>
    </g>
  </svg>
</template>

<style scoped>
.ride { display: block; width: 100%; height: 100%; pointer-events: none; --cycle: 1.3s; }
.busy { --cycle: .64s; }
.arrival { transform-origin: 108px 92px; animation: arrive .32s ease-out; }
@keyframes arrive { from { opacity: 0; transform: scale(.75); } }
.riding :is(.wheel, .crank, .pedal) { animation: spin var(--cycle) linear infinite; }
.riding .pedal { animation-direction: reverse; }
@keyframes spin { to { transform: rotate(360deg); } }
.ride:not(.riding) .riding-leg { visibility: hidden; }
.rider-bob { transform-origin: 84px 48px; }
.riding .rider-bob { animation: breathe calc(var(--cycle) / 2) ease-in-out alternate infinite; }
.busy .rider-bob { rotate: 4deg; }
.riding .scarf { transform-origin: 100px 32px; animation: wave calc(var(--cycle) / 4) ease-in-out alternate infinite; }
@keyframes wave { to { transform: rotate(10deg); } }
.streaks { animation: rush .52s linear infinite; }
@keyframes rush {
  from { transform: translateX(6px); opacity: 0; }
  40% { opacity: 1; }
  to { transform: translateX(-15px); opacity: 0; }
}
.resting .rider-bob { animation: breathe 3.4s ease-in-out alternate infinite; }
@keyframes breathe { to { transform: translateY(-1.3px); } }
.resting .wing { transform-origin: 82px 40px; animation: preen 7s ease-in-out infinite; }
@keyframes preen { 0%, 38%, 53%, 66%, 100% { transform: rotate(0); } 45%, 59% { transform: rotate(-12deg); } }
.greeting .wing { animation: wave-hello .43s ease-in-out alternate 4; }
@keyframes wave-hello { to { transform: rotate(40deg); } }
.resting .reflector { animation: reflect 2.8s ease-in-out infinite; }
@keyframes reflect { 0%, 100% { opacity: .35; } 50% { opacity: 1; } }
.nodding .rider-bob { animation: nod .6s ease-in-out; }
@keyframes nod { 50% { transform: rotate(5deg); } }
.salute { transform-origin: 89px 42px; animation: salute .45s ease-in-out 2; }
@keyframes salute { 50% { transform: rotate(-26deg); } }
.spark, .surprise { transform-box: fill-box; transform-origin: center; animation: pop .42s ease-out; }
@keyframes pop { from { transform: scale(.45); } 65% { transform: scale(1.25); } }
[data-task="failure"] .rider-bob, [data-task="interrupted"] .rider-bob { animation: startle .42s ease-out; }
@keyframes startle { 30% { transform: translate(-3px, -1px) rotate(-2deg); } }
.phone-pose { animation: lift-phone .18s ease-out; }
@keyframes lift-phone { from { opacity: 0; transform: translateY(5px); } }
.bell-drawing.ringing { transform-origin: 128px 45px; animation: ring .13s ease-in-out alternate 4; }
@keyframes ring { to { transform: rotate(14deg); } }
</style>
