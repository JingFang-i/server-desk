<script setup lang="ts">
import { computed } from "vue";
import type { PelicanTask } from "./PelicanRide.vue";

const props = defineProps<{ task: PelicanTask; riding: boolean; answering: boolean }>();
// 不同任务走过同一片港湾，哪怕看不到文字，也可以从天色和道具识别任务。
const sky = computed(() => {
  if (props.answering || props.task === "upload") return "sunset";
  if (props.task === "terminal" || props.task === "observe") return "moonlight";
  return "morning";
});
</script>

<!-- 与车轮共用 216 × 104 坐标系。路标可循环平移，远处的灯塔始终靠右。 -->
<template>
  <g class="coast" :class="[sky, { riding, answering }]" :data-sky="sky">
    <defs>
      <linearGradient id="night" x2="0" y2="1">
        <stop stop-color="#122343" />
        <stop offset=".61" stop-color="#455b99" />
        <stop offset="1" stop-color="#ed97a2" />
      </linearGradient>
      <linearGradient id="dawn" x2="0" y2="1">
        <stop stop-color="#145088" />
        <stop offset=".7" stop-color="#61c4da" />
        <stop offset="1" stop-color="#feebad" />
      </linearGradient>
      <linearGradient id="dusk" x2="0" y2="1">
        <stop stop-color="#382851" />
        <stop offset=".54" stop-color="#a85569" />
        <stop offset="1" stop-color="#ffc077" />
      </linearGradient>
      <linearGradient id="sea" x2="0" y2="1">
        <stop stop-color="#4586ac" /><stop offset="1" stop-color="#12355b" />
      </linearGradient>
      <linearGradient id="beam">
        <stop stop-color="#ffdf8a" stop-opacity="0" /><stop offset="1" stop-color="#ffea9d" stop-opacity=".7" />
      </linearGradient>
      <path id="star" d="M0-3 .7-.7 3 0 .7.7 0 3-.7.7-3 0-.7-.7Z" />
      <g id="pier" stroke="#0c203a" stroke-width="2.3">
        <path d="M0 78h48M0 85h48M12 77v15m24-15v15" />
        <path d="M0 76.5h48" stroke="#7292b1" stroke-width=".9" />
        <path d="M8 100h20" stroke="#9cc4da" stroke-width="1.5" stroke-linecap="round" opacity=".64" />
      </g>
    </defs>
    <path fill="url(#night)" d="M0 0h216v69H0z" />
    <path class="dawn" fill="url(#dawn)" d="M0 0h216v69H0z" />
    <path class="dusk" fill="url(#dusk)" d="M0 0h216v69H0z" />
    <g class="stars" fill="#ffefc2">
      <use href="#star" x="40" y="31" />
      <use href="#star" x="74" y="13" />
      <use href="#star" x="159" y="9" />
      <use href="#star" x="182" y="31" />
      <path d="M9 44h.1m19-7h.1m9-26h.1m28 14h.1m-6 9h.1M89 7h.1m12 14h.1m7-10h.1m39 3h.1m28-4h.1m-9 28h.1m42-3h.1" stroke="#c7e5ff" stroke-width="1.7" stroke-linecap="round" />
    </g>
    <g transform="translate(14 6)">
      <circle cx="54" cy="19" r="14" fill="#fff0c3" opacity=".1" />
      <circle v-if="sky !== 'moonlight'" cx="54" cy="19" r="8" fill="#fff0bc" />
      <path v-else d="M53 10a9 9 0 1 0 10 13A9 9 0 0 1 53 10" fill="#ffe8a4" />
    </g>
    <g v-if="task === 'observe'" class="trace" stroke="#87ffe0" stroke-linecap="round" opacity=".85">
      <path d="M106 16h11l4-6 5 13 4-7h22" stroke-width="1.4" />
      <circle cx="153" cy="16" r="2" fill="#e3fff1" />
    </g>
    <g v-if="task === 'upload' || task === 'download'" class="airmail" :class="{ down: task === 'download' }">
      <path d="M8 49q17-22 35-17" stroke-dasharray="3 3" stroke="#fff1c5" stroke-width="1.5" />
      <path d="M41 29l15-3-7 11-2-5Z" fill="#fff6ca" stroke="#875244" />
      <path d="M47 32l8-5-5 6Z" fill="#eca360" />
    </g>
    <g class="clouds" fill="#ffedef" opacity=".3">
      <path d="M-6 44q3-4 9-3c2-7 12-8 15 0 6-1 8 0 10 3zm147 4q3-4 8-3 4-9 12-3 4-1 9 6zM67 26q2-3 6-2c2-5 9-6 12 0q5-1 8 2Z" />
      <path d="M29 47h11m117 4h16m-99-22h6" stroke="#fff" stroke-linecap="round" />
    </g>
    <!-- 海湾远岸与点灯的楼群 -->
    <path d="M0 56 17 50l11 4 23-12 25 11 35-9 46 17 25-10 17 6 17-8v21H0Z" fill="#344778" opacity=".7" />
    <path d="M0 67V53h6V48h6v13h5V51h11v10h6V45h3v-4h5v4h4v10h8v-6h9v11h5v-4h4v10h93V56h7v6h10v6Z" fill="#213862" />
    <path d="M8 52h2m-2 4h2m9-2h5m0 4h2m-7 4h2m15-14h2m3 0h2m-7 4h2m-2 5h2m3 4h2m6-3h3m5-6h4m107 8h2" stroke="#ffdd92" stroke-width="1.6" />
    <path fill="url(#sea)" d="M0 67h216v24H0z" />
    <path d="M2 70h18m11 1h9m-18 3h10m8 7h11m122-8h12m-21 8h12m10 2h21M7 81h9" stroke="#95def7" opacity=".55" />
    <path d="M47 69h11m-8 3h12m128 2h7m-13 8h8m-155-7h4" stroke="#ffdc9a" />
    <!-- 灯塔和岩岸 -->
    <path class="beam" d="m193 44-49-12v22l49-8Z" fill="url(#beam)" />
    <path d="M173 71l9-6h7l6-4 21-1v15l-16-4Z" fill="#152e50" />
    <path d="M189 65l2-17h6l2 17Z" fill="#ffebce" stroke="#2c3554" />
    <path d="M190 54h8l.5 4h-9Z" fill="#f06958" />
    <path d="M191 48v-6h6v6Z" fill="#ffeaa3" stroke="#362d4b" />
    <path d="M188 42l6-5 6 5Zm0 5h12v2h-12Z" fill="#1d2a4c" />
    <circle cx="194" cy="45" r="4" fill="#ffe699" opacity=".3" />
    <path d="M0 91h216v13H0z" fill="#263e5b" />
    <path d="M0 92h216" stroke="#58769a" stroke-width="1.5" />
    <g class="rail">
      <use v-for="i in 6" :key="i" href="#pier" :x="(i - 1) * 48" />
    </g>
  </g>
</template>

<style scoped>
.dawn, .dusk { opacity: 0; }
.dawn, .dusk, .stars { transition: opacity .45s ease; }
.morning .dawn, .sunset .dusk { opacity: 1; }
.morning .stars { opacity: 0; }
.moonlight .stars { animation: shimmer 2.2s ease-in-out alternate infinite; }
.trace { animation: shimmer 1.1s ease-in-out alternate infinite; }
.airmail { animation: flight 3s ease-in-out infinite; }
.airmail.down { animation-direction: reverse; }
/* 护栏每段长 48，车轮一周约前进 126 个单位。 */
.riding .rail { animation: pass calc(var(--cycle) * .38) linear infinite; }
.riding .clouds { animation: drift 6s ease-in-out alternate infinite; }
.answering .beam, .morning .beam { transform-origin: 194px 45px; animation: signal 2s ease-in-out alternate infinite; }
@keyframes shimmer { to { opacity: .35; } }
@keyframes flight {
  0% { opacity: 0; transform: translate(-10px, 7px); }
  28%, 67% { opacity: 1; }
  100% { opacity: 0; transform: translate(36px, -9px); }
}
@keyframes pass { to { transform: translateX(-48px); } }
@keyframes drift { to { transform: translateX(-24px); } }
@keyframes signal { to { transform: rotate(14deg); opacity: .55; } }
</style>
