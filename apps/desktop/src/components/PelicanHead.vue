<script setup lang="ts">
defineProps<{ resting?: boolean; calling?: boolean }>();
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
    <!-- 打盹时眼缝与眼睛并存：眼睛压扁成缝（scaleY），偶尔睁开扫一眼 -->
    <path v-if="resting && !calling" d="M1 -3 Q4 0 7 -3" fill="none" stroke-width="1.8" />
    <g class="eye-open" :class="{ drowsing: resting && !calling }">
      <ellipse cx="4" cy="-3" rx="2.3" ry="3" fill="#26383b" stroke="none" />
      <circle cx="4.7" cy="-4" r=".8" fill="white" stroke="none" />
    </g>
    <ellipse cx="3" cy="3" rx="3.6" ry="1.7" fill="#efb28b" stroke="none" />
    <!-- 翻檐骑行帽：浅色帽缝与前倾帽檐在小尺寸下也能区分方向 -->
    <path d="M-13 -6 Q-14 -15 -5 -18 Q4 -21 10 -15 L12 -11 18 -10 Q18 -7 10 -7 Q-1 -11 -11 -4Z" fill="#4bb5a4" />
    <path d="M-12 -7 Q-2 -12 11 -10 L18 -10 Q16 -7 9 -7 Q-2 -9 -11 -4Z" fill="#276e68" />
    <path d="M-5 -16 Q0 -16 3 -12" fill="none" stroke="#9ce0c5" />
  </g>
</template>

<style scoped>
.pouch { transform-box: fill-box; transform-origin: left top; transition: transform .11s ease-out; }
.pouch.open { transform: rotate(12deg); }
/* 打盹：大部分时间闭眼成缝，每 7s 睁眼扫一下再闭上 */
.eye-open { transform-box: fill-box; transform-origin: center; }
.eye-open.drowsing { animation: drowse 7s ease-in-out infinite; }
@keyframes drowse { 0%, 80%, 100% { transform: scaleY(.12); } 86%, 92% { transform: scaleY(1); } }
@media (prefers-reduced-motion: reduce) {
  .pouch { transition: none; }
  .eye-open.drowsing { animation: none; transform: scaleY(.12); }
}
</style>
