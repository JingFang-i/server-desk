<script setup lang="ts">
import { computed } from "vue";
import type { PelicanTask } from "./PelicanRide.vue";

const props = defineProps<{ resting?: boolean; calling?: boolean; task?: PelicanTask }>();
const dozing = computed(() => props.resting && !props.calling &&
  (!props.task || props.task === "idle" || props.task === "locked"));
</script>

<!-- 原点在颈部上方。车上和车位共用同一头像，嘴囊绕喙根张合。 -->
<template>
  <g stroke="#283b40" stroke-width="1.6" stroke-linejoin="round" stroke-linecap="round">
    <path d="M-12 13 Q-13 8 -11 3 L-14 5 Q-14 0 -10 -4 C-8 -15 9 -16 14 -6 Q17 -2 14 4 L9 10 Q6 15 0 17 Z" fill="#fff3d5" />
    <path d="M-7 6 Q-4 13 3 13 L0 16 -9 13Z" fill="#dbcbae" stroke="none" />
    <g class="pouch" :class="{ open: calling }">
      <path d="M11 0 L48 5 Q45 13 36 16 Q25 20 17 15 Q12 12 10 6Z" fill="#f59b53" />
      <path d="M16 7 Q24 17 37 12 Q27 19 19 14Z" fill="#d77749" stroke="none" />
    </g>
    <path d="M10 -3 C20 -5 34 -1 46 2 Q52 3 50 7 L48 10 46 6 Q27 6 10 2Z" fill="#ffca69" />
    <path d="M17 -1 Q32 -1 41 2" fill="none" stroke="#ffe7a0" stroke-width="1.6" />
    <path v-if="task === 'success'" d="M1-2Q4-7 7-2" fill="none" stroke-width="2" />
    <g v-else>
      <path v-if="dozing" d="M1 -3 Q4 0 7 -3" fill="none" stroke-width="1.8" />
      <g class="eye-open" :class="{ drowsing: dozing }">
        <ellipse v-if="task === 'failure' || task === 'interrupted'" cx="4" cy="-2" rx="4.2" ry="4.5" fill="#fff" stroke-width="1.2" />
        <ellipse cx="4" cy="-3" rx="2.3" ry="3" fill="#26383b" stroke="none" />
        <circle cx="4.7" cy="-4" r=".8" fill="white" stroke="none" />
      </g>
    </g>
    <ellipse cx="3" cy="3" rx="3.6" ry="1.7" fill="#efb28b" stroke="none" />
    <!-- 翻檐骑行帽：浅色帽缝与前倾帽檐在小尺寸下也能区分方向 -->
    <path d="M-13 -6 Q-14 -15 -5 -18 Q4 -21 10 -15 L12 -11 18 -10 Q18 -7 10 -7 Q-1 -11 -11 -4Z" fill="#55afff" />
    <path d="M-12 -7 Q-2 -12 11 -10 L18 -10 Q16 -7 9 -7 Q-2 -9 -11 -4Z" fill="#1f609d" />
    <path d="M-5 -16 Q0 -16 3 -12" fill="none" stroke="#caeaff" />
    <!-- 头像也用同一套工作装束，缩到屏幕边缘仍可分辨正在做什么。 -->
    <g v-if="task === 'interrupted'">
      <path d="M-6-1 Q-13 7-7 9 Q-1 10-6-1Z" fill="#74ceff" stroke-width="1.2" />
      <path d="M-14-14L-18-18M-16-10L-22-11" stroke="#ffbc77" stroke-width="2.3" />
      <circle cx="28" cy="-12" r="8.5" fill="#dc435a" />
      <path d="M25-15L31-9M25-9L31-15" stroke="#fff" stroke-width="2.8" />
    </g>
    <g v-else-if="task === 'connect' || task === 'connected'">
      <path d="M-9 0Q-9-15 2-18" fill="none" stroke-width="3" />
      <path d="M-8 2Q-7 11 4 10" fill="none" stroke-width="1.8" />
      <circle cx="-8" cy="1" r="5.5" fill="#255275" />
      <circle cx="-8" cy="1" r="2.7" :fill="task === 'connected' ? '#65ffbb' : '#ffd37d'" stroke="none" />
      <rect x="2" y="8" width="5" height="3" rx="1.5" fill="#26383b" />
    </g>
    <g v-else-if="task === 'terminal' || task === 'observe'">
      <path d="M-12-2L-2-4" fill="none" stroke-width="2.5" />
      <rect x="-2" y="-7" width="12" height="10" rx="3" fill="#61dfec" fill-opacity=".27" stroke-width="1.9" />
      <path d="M0-3l2-2" stroke="white" />
    </g>
    <g v-else-if="task === 'upload' || task === 'download'" transform="translate(46 8)">
      <g class="letter">
        <rect x="-7.5" y="0" width="15" height="11" rx="1.5" fill="#fff1c4" />
        <path d="M-6.5 1L0 6 6.5 1" :stroke="task === 'upload' ? '#1d68a7' : '#097566'" stroke-width="1.5" fill="none" />
      </g>
    </g>
    <path v-else-if="task === 'failure'" d="M-8-1q-7 8-1 9 6 0 1-9Z" fill="#74ceff" stroke-width="1.3" />
  </g>
</template>

<style scoped>
.pouch { transform-box: fill-box; transform-origin: left top; transition: transform .11s ease-out; }
.pouch.open { transform: rotate(12deg); }
.letter { animation: flutter calc(var(--cycle, 1.3s) / 2) ease-in-out alternate infinite; }
@keyframes flutter { from { transform: rotate(6deg); } to { transform: rotate(24deg); } }
/* 打盹：大部分时间闭眼成缝，每 7s 睁眼扫一下再闭上 */
.eye-open { transform-box: fill-box; transform-origin: center; }
.eye-open:not(.drowsing) { animation: blink 6.4s ease-in-out infinite; }
@keyframes blink {
  0%, 40%, 44%, 73%, 77%, 81%, 100% { transform: scaleY(1); }
  42%, 75%, 79% { transform: scaleY(.06); }
}
.eye-open.drowsing { animation: drowse 7s ease-in-out infinite; }
@keyframes drowse { 0%, 80%, 100% { transform: scaleY(.12); } 86%, 92% { transform: scaleY(1); } }
@media (prefers-reduced-motion: reduce) {
  .pouch { transition: none; }
  .letter { animation: none; }
  .eye-open:not(.drowsing) { animation: none; }
  .eye-open.drowsing { animation: none; transform: scaleY(.12); }
}
</style>
