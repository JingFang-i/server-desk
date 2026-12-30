<script setup lang="ts">
import { computed } from "vue";
import PelicanRide, { type PelicanTask } from "./PelicanRide.vue";

// 停车时沿用骑行的整辆车，天气与提示标记单独退场。
const props = withDefaults(defineProps<{
  task: PelicanTask;
  answering?: boolean;
  urgent?: boolean;
  count?: number;
  near?: boolean;
  compact?: boolean;
  scene?: boolean;
  greeting?: boolean;
  singing?: boolean;
  ringing?: boolean;
  nodding?: boolean;
  hideStormBadge?: boolean;
}>(), { compact: true, answering: false, urgent: false, count: 0, singing: false, ringing: false, nodding: false, hideStormBadge: false });
const storm = computed(() => props.task === "failure" || props.task === "interrupted");
const sleeping = computed(() => !props.answering && !props.greeting && !props.singing && props.task === "locked");
</script>

<template>
  <div class="desktop-pet" role="img" :data-job="task" :class="{
    'is-near': near, celebrating: scene && task === 'success',
  }">
    <PelicanRide :task="task" :compact="compact" :riding="false" :busy="false" :answering="answering"
      :urgent="urgent" :nodding="nodding" :vocalizing="singing" :ringing="ringing" :greeting="greeting && !answering">
      <g transform="translate(78 30)" stroke="#233840" stroke-width="2" stroke-linejoin="round" stroke-linecap="round">
        <g v-if="scene && !answering" class="weather">
          <g v-if="storm">
            <path fill="#a4c6df" d="M-41 -13C-55 -13 -52 -28 -42 -26Q-35 -38 -23 -28C-8 -29 -6 -13 -19 -13Z" />
            <path d="M-47 -20 Q-43 -24 -39 -22Q-35 -31 -27 -26" stroke="#deeeff" />
            <path v-for="i in 4" :key="i" class="rain" :style="{ animationDelay: -i * .31 + 's' }"
              :d="'M' + (-48 + i * 7) + ' -8l-3 7'" stroke="#78d8ff" stroke-width="2.7" />
            <ellipse cx="10" cy="66" rx="62" ry="5" stroke="none" fill="#7dc4f080" />
          </g>
          <g v-else-if="task === 'success'" class="stars" fill="#ffe093" stroke-width="1.5">
            <path d="M-48 -26Q-48 -15 -59 -14Q-48 -13 -48 -2Q-46 -13 -36 -14Q-46 -15 -48 -26Z" />
            <path d="M64 -32Q64 -24 56 -23Q64 -22 64 -15Q65 -22 72 -23Q65 -24 64 -32Z" />
            <path d="M76 9L79 15L86 16L81 21L82 28L76 24L70 28L71 21L66 16L73 15Z" />
          </g>
          <g v-else-if="task === 'locked'">
            <path d="M-38 -28A14 14 0 1 0 -33 -7Q-54 -7 -38 -28Z" fill="#ffe39c" />
          </g>
          <g v-else-if="task === 'connected'" stroke="#49cbac" class="radar">
            <path d="M-39 0Q-40 -15 -26 -21M-32 0Q-33 -10 -23 -15M-25 0Q-26 -5 -21 -8" />
          </g>
        </g>
        <g v-if="sleeping" class="sleep" stroke="#82c2ff" stroke-width="2.7">
          <path d="M-17 -14H-10L-17 -7H-10 M-5 -27H4L-5 -18H4" />
        </g>
        <g v-else-if="greeting && !answering" class="heart">
          <path d="M-32 -9C-49 -20 -34 -28 -32 -20C-26 -29 -17 -19 -32 -9Z" fill="#ff827c" stroke-width="1.5" />
        </g>
      </g>
    </PelicanRide>
    <span v-if="(answering && count) || (storm && !hideStormBadge)" class="count" :class="{ urgent: urgent || storm }">
      {{ count > 99 ? "99+" : count || "!" }}
    </span>
  </div>
</template>

<style scoped>
.desktop-pet {
  position: relative; width: 100%; height: 100%; pointer-events: none;
  filter: drop-shadow(0 1px 1px #13243151); transition: opacity .24s ease;
}
.is-near { opacity: 0; transition-duration: .12s; }
.celebrating .ride { animation: hop .56s ease-out 2; }
.weather { animation: dissolve 5.4s ease-out both; }
.stars, .heart { transform-origin: center; animation: glint 1.05s ease-in-out 4 alternate; }
.rain { animation: drop 1.14s ease-in infinite; }
.radar, .sleep { animation: drift 3.5s ease-in-out infinite; }
.count {
  position: absolute; top: 2px; right: 2px; min-width: 16px; padding: 0 4px;
  text-align: center; font: 700 10px/16px var(--sans); font-variant-numeric: tabular-nums;
  color: #102236; background: var(--signal); border-radius: 9px; border: 1px solid #283b40;
}
.urgent { background: #a72943; color: white; border-color: #ffc2b6; }
@keyframes hop { 0%, 100% { transform: translateY(0); } 42% { transform: translateY(-4px); } }
@keyframes glint { to { transform: translateY(-3px) scale(.95); } }
@keyframes dissolve { 0%, 100% { opacity: 0; } 11%, 79% { opacity: 1; } }
@keyframes drop { from { opacity: 0; } 18% { opacity: 1; } to { opacity: 0; transform: translate(-5px, 23px); } }
@keyframes drift { 0%, 100% { opacity: 0; } 40%, 70% { opacity: 1; } 90%, 100% { transform: translateY(-5px); } }
@media (prefers-reduced-motion: reduce) {
  .desktop-pet, .desktop-pet * { animation: none !important; transition: none; }
}
</style>
