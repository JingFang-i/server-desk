<script setup lang="ts">
import type { PelicanTask } from "./PelicanRide.vue";

defineProps<{ task: PelicanTask }>();
</script>

<!-- 后轮货架上的物件随工作切换，所有形态的底部都落在 y=52。 -->
<template>
  <g stroke="#263c43" stroke-width="1.7">
    <g v-if="task === 'upload' || task === 'download'">
      <path d="M23 35 27 29H46L50 35V52H23Z" fill="#e5a061" />
      <path d="M24 35 27 30H46L49 35Z" fill="#ffdb95" stroke="none" />
      <path d="M34 30H39L40 39H33Z" fill="#b76b3d" stroke="none" />
      <path d="M23 35H50" stroke-width="1.2" />
      <rect x="29" y="36" width="15" height="15" rx="3" :fill="task === 'upload' ? '#1d68a7' : '#097566'" stroke-width="1.2" />
      <g :transform="task === 'upload' ? '' : 'rotate(180 36.5 43.5)'">
        <path class="arrow" d="M36.5 48V39M32.5 43l4-4 4 4" stroke="#fff8dc" stroke-width="2.4" />
      </g>
    </g>
    <g v-else-if="task === 'terminal' || task === 'observe'">
      <rect x="22" y="30" width="29" height="22" rx="3.5" fill="#99c8db" />
      <rect x="24" y="33" width="25" height="16" rx="2" fill="#102643" stroke-width="1.1" />
      <g v-if="task === 'terminal'" stroke="#8ef6ca" stroke-width="2.3">
        <path d="M29 37l5 4-5 4" />
        <path class="cursor" d="M37 45h6" />
      </g>
      <path v-else class="waveform" d="M26 42h5l3-6 4 10 3-6 2 2h4" stroke="#8ef6ca" stroke-width="1.9" />
    </g>
    <g v-else-if="task === 'connect' || task === 'connected'">
      <path d="M45 38V32" stroke-width="3" />
      <circle cx="45" cy="32" r="2.4" fill="#ffe5a6" />
      <g v-if="task === 'connect'" stroke="#fff5b9" stroke-width="2">
        <path class="ping" d="M41 28q-4 4 0 8m8-8q4 4 0 8" />
        <path class="ping outer" d="M38 25q-7 7 0 14m14-14q7 7 0 14" />
      </g>
      <rect x="23" y="37" width="28" height="15" rx="3" fill="#739eb2" />
      <rect x="26" y="40" width="21" height="9" rx="2" fill="#163044" stroke="none" />
      <path d="M29 43h6M29 46h6" stroke="#8cb3c1" stroke-width="1.3" />
      <circle :class="{ ping: task === 'connect' }" cx="41.5" cy="44.5" r="3"
        :fill="task === 'connected' ? '#59ffb4' : '#ffbd51'" stroke="none" />
    </g>
    <g v-else>
      <path d="M25 36L49 35L52 51L26 52Z" fill="#bd8354" />
      <path d="M24 36L49 34L50 40L39 44L25 41Z" fill="#efbd80" stroke-width="1.4" />
      <g v-if="task === 'locked'">
        <path d="M33 39V34a4 4 0 0 1 8 0v5" stroke-width="4.5" />
        <path d="M33 39V34a4 4 0 0 1 8 0v5" stroke="#d5e1e6" stroke-width="2" />
        <rect x="29" y="37" width="16" height="13" rx="3" fill="#ffc958" />
        <path d="M37 42v4" stroke-width="2.6" />
      </g>
      <g v-else-if="task === 'success' || task === 'failure' || task === 'interrupted'">
        <circle cx="37" cy="41" r="9" :fill="task === 'success' ? '#128063' : '#c33f4d'" />
        <path v-if="task === 'success'" d="M32.5 41l3.5 3.5 6-7" stroke="#fff8dd" stroke-width="2.4" />
        <path v-else d="M37 36v5.5m0 4v.1" stroke="#fff8dd" stroke-width="2.8" />
      </g>
      <g v-else>
        <path d="M36 36L38 50" stroke="#835536" stroke-width="2.7" />
        <rect x="35.5" y="42" width="4" height="3" rx=".6" fill="#f6d188" stroke="#654e3e" stroke-width=".8" />
      </g>
    </g>
  </g>
</template>

<style scoped>
.arrow { animation: transfer .75s ease-in-out infinite alternate; }
@keyframes transfer { from { transform: translateY(1px); } to { transform: translateY(-1px); } }
.cursor { animation: blink 1.05s steps(1) infinite; }
@keyframes blink { 65% { opacity: .25; } }
.waveform { animation: scan 1.45s linear infinite; }
@keyframes scan { from { stroke-dasharray: 36 5; stroke-dashoffset: 36; } to { stroke-dasharray: 36 5; stroke-dashoffset: -5; } }
.ping { animation: signal 1.15s ease-in-out infinite; }
.outer { animation-delay: .22s; }
@keyframes signal { 0%, 100% { opacity: .32; } 45% { opacity: 1; } }
</style>
