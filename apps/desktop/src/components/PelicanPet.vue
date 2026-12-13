<script setup lang="ts">
import PelicanHead from "./PelicanHead.vue";
import type { PelicanTask } from "./PelicanRide.vue";

defineProps<{
  task: PelicanTask;
  answering: boolean;
  urgent: boolean;
  riding: boolean;
  count: number;
  near: boolean;
}>();
</script>

<template>
  <!-- 透明桌宠只传达状态。原生窗口穿透鼠标，所有操作由托盘面板承担。 -->
  <div class="desktop-pet" role="img" :class="{ 'is-near': near, pedaling: riding, calling: answering }">
    <svg viewBox="-25 -30 84 70" fill="none" aria-hidden="true">
      <g class="bird" stroke="#283b40" stroke-width="2" stroke-linejoin="round" stroke-linecap="round">
        <path d="M-11 8 Q-8 17 -16 28 Q-12 35 1 33 Q11 25 7 10Z" fill="#fff1d2" />
        <path class="scarf" d="M-9 17 L-20 14 L-17 20 L-21 24 L-8 22Z" fill="#e7755e" stroke-width="1.5" />
        <path d="M-10 14 Q-2 19 8 14 L8 21 Q1 25 -12 21Z" fill="#fa8466" />
        <PelicanHead :task="answering ? 'idle' : task" :resting="!riding && !answering" :calling="answering" />
        <g v-if="answering">
          <path d="M-14 -9 L-7 -6 L-9 0 L-13 0 Q-14 5 -9 9 L-6 6 L-1 11 L-5 16 Q-10 17 -16 9 Q-22 0 -17 -8Z"
            fill="#52cbbf" />
          <path d="M-18 -14 L-21 -17 M-19 -10 H-21" stroke="#ffd383" />
        </g>
        <g v-else-if="task === 'locked'" transform="translate(27 25)">
          <path d="M0 0 V-3 A4 4 0 0 1 8 -3 V0" stroke="#283b40" stroke-width="5" />
          <path d="M0 0 V-3 A4 4 0 0 1 8 -3 V0" stroke="#e0e6ec" />
          <rect x="-3" y="-1" width="14" height="10" rx="2" fill="#b1c4db" />
        </g>
        <path v-else-if="task === 'success'" class="spark" fill="#ffe487" stroke-width="1.4"
          d="M32 -23 L35 -16 L42 -13 L35 -10 L32 -3 L29 -10 L22 -13 L29 -16Z" />
        <path v-else-if="task === 'idle'" class="sleep" d="M23 -13 H30 L23 -6 H30 M36 -23 H42 L36 -17 H42"
          stroke="#dbf2ff" stroke-width="2.5" />
      </g>
    </svg>
    <span v-if="answering || task === 'failure' || task === 'interrupted' || (riding && count > 1)"
      class="count" :class="{ urgent }">{{ count > 99 ? '99+' : count }}</span>
  </div>
</template>

<style scoped>
.desktop-pet {
  position: relative; width: 100%; height: 100%;
  filter: drop-shadow(0 1px 1px #0c19376e); transition: opacity .24s ease;
}
.is-near { opacity: 0; transition-duration: .12s; }
svg { display: block; width: 100%; height: 100%; }
.bird { animation: breathe 2.7s ease-in-out alternate infinite; }
.pedaling .bird { animation-duration: .46s; }
.pedaling .scarf { transform-origin: -9px 19px; animation: flutter .32s alternate infinite; }
.calling .bird { animation: answer 2s ease-out infinite; }
.sleep { animation: drift 3.2s ease-in-out infinite; }
.spark { transform-origin: 32px -13px; animation: twinkle .55s ease-in-out alternate 4; }
.count {
  position: absolute; top: 0; right: 1px; min-width: 16px; padding: 0 4px;
  text-align: center; font: 700 10px/16px var(--sans); font-variant-numeric: tabular-nums;
  color: #102236; background: var(--signal); border-radius: 9px; border: 1px solid #283b40;
}
.urgent { background: #a72943; color: white; border-color: #ffc2b6; }
@keyframes breathe { to { transform: translateY(-2.5px); } }
@keyframes flutter { to { transform: rotate(18deg); } }
@keyframes answer { 4%, 14% { transform: rotate(-4deg); } 9%, 18% { transform: rotate(1deg); } }
@keyframes drift { 0%, 100% { opacity: 0; } 40%, 70% { opacity: 1; } 90%, 100% { transform: translateY(-4px); } }
@keyframes twinkle { to { transform: scale(.7) rotate(25deg); } }
</style>
