<script setup lang="ts">
import { computed } from "vue";
import PelicanHead from "./PelicanHead.vue";
import type { PelicanTask } from "./PelicanRide.vue";

const props = defineProps<{
  task: PelicanTask;
  answering: boolean;
  urgent: boolean;
  riding: boolean;
  count: number;
  near: boolean;
  scene?: boolean;
  greeting?: boolean;
  singing?: boolean;
}>();
const storm = computed(() => props.task === "failure" || props.task === "interrupted");
const sleeping = computed(() => !props.answering && !props.greeting && !props.singing && props.task === "locked");
</script>

<template>
  <div class="desktop-pet" role="img" :data-job="task" :class="{
    'is-near': near, calling: answering || singing, waving: greeting, sleeping, celebrating: scene && task === 'success',
  }">
    <svg viewBox="-60 -34 120 106" fill="none" stroke="#233840" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" aria-hidden="true">
      <!-- 天气只随一次事件短暂出现；常态没有底板。 -->
      <g v-if="scene && !answering" class="weather">
        <g v-if="storm">
          <path fill="#a4c6df" d="M-41 -13C-55 -13 -52 -28 -42 -26Q-35 -38 -23 -28C-8 -29 -6 -13 -19 -13Z" />
          <path d="M-47 -20 Q-43 -24 -39 -22Q-35 -31 -27 -26" stroke="#deeeff" />
          <path v-for="i in 4" :key="i" class="rain" :style="{ animationDelay: -i * .31 + 's' }"
            :d="'M' + (-48 + i * 7) + ' -8l-3 7'" stroke="#78d8ff" stroke-width="2.7" />
          <ellipse cx="-10" cy="62" rx="42" ry="6" stroke="none" fill="#7dc4f080" />
        </g>
        <g v-else-if="task === 'success'" class="stars" fill="#ffe093" stroke-width="1.5">
          <path d="M-37 -21Q-37 -10 -48 -9Q-37 -8 -37 3Q-35 -8 -25 -9Q-35 -10 -37 -21Z" />
          <path d="M37 -29Q37 -21 29 -21Q37 -20 37 -12Q38 -20 45 -21Q38 -21 37 -29Z" />
          <path d="M39 28L42 34L49 35L43 40L44 47L39 43L32 47L34 40L29 35L36 34Z" />
        </g>
        <g v-else-if="task === 'locked'">
          <path d="M-26 -28A14 14 0 1 0 -21 -7Q-42 -7 -26 -28Z" fill="#ffe39c" />
          <circle cx="-42" cy="2" r="1.7" fill="#ffe39c" stroke="none" />
        </g>
        <g v-else-if="task === 'connected'" stroke="#49cbac" class="radar">
          <path d="M-39 0Q-40 -15 -26 -21M-32 0Q-33 -10 -23 -15M-25 0Q-26 -5 -21 -8" />
        </g>
      </g>
      <ellipse cx="-8" cy="64.5" rx="32" ry="4" fill="#17293d38" stroke="none" />
      <g class="stance">
        <!-- 蹼足、尾羽、腹部和翅膀分别绕关节活动。 -->
        <g fill="#ffa94f">
          <path d="M-24 49L-23 59Q-31 66 -21 66H-9Q-5 64 -10 61L-16 58L-16 49Z" />
          <path class="toe" d="M-5 50L-4 59Q-9 66 -2 66H12Q17 64 12 61L3 58L3 49Z" />
        </g>
        <g class="breath">
          <path d="M-33 30Q-47 27 -54 20Q-54 34 -46 36L-52 36Q-48 45 -32 43" fill="#b5cbd0" />
          <path d="M-12 2Q-12 16 -27 21C-58 30 -40 58 -12 58Q14 59 16 40C17 28 6 19 9 7Z" fill="#fff2d5" />
          <path d="M-36 42Q-12 65 13 42Q9 59 -13 57Q-31 56 -36 42" fill="#e8cfaf" stroke="none" />
          <path class="scarf" d="M-10 16Q-25 5 -42 10L-35 14L-42 18Q-25 15 -15 24Z" fill="#eb735c" />
          <path d="M-13 12Q-4 20 10 14L12 20Q2 29 -17 20Z" fill="#fb8668" />
          <!-- 斜挎邮包上的小灯提示常驻连接，无需一直显示状态栏。 -->
          <path d="M-13 22L2 38" stroke="#805034" stroke-width="5" />
          <g transform="translate(-5 33) rotate(-9)">
            <rect width="22" height="17" rx="4" fill="#226389" />
            <path d="M0 4Q0 0 4 0H18Q22 0 22 4V6L11 10L0 6Z" fill="#499ed0" stroke-width="1.6" />
            <circle cx="11" cy="9" r="2.9" :fill="task === 'connected' ? '#75ffbe' : storm ? '#ff827c' : '#ffd980'" stroke-width="1.4" />
          </g>
          <g class="wing">
            <path d="M-17 26Q-26 21 -33 30Q-36 35 -44 37Q-42 44 -35 44L-38 47Q-26 53 -15 44Q-7 32 -17 26Z" fill="#fffae6" />
            <path d="M-34 43Q-25 42 -22 37M-28 46Q-20 44 -17 39" stroke="#d3bfa5" stroke-width="1.6" />
          </g>
          <g class="neck">
            <PelicanHead :task="answering ? 'idle' : task" :resting="sleeping" :calling="answering || singing" />
          </g>
        </g>
      </g>
      <g v-if="sleeping" class="sleep" stroke="#82c2ff" stroke-width="2.7">
        <path d="M26 -6H33L26 1H33 M38 -19H47L38 -10H47" />
      </g>
      <g v-if="singing" stroke="#ffb853" stroke-width="3">
        <path d="M51 -4L56 -8M53 3H58M52 12L57 15" />
      </g>
      <g v-else-if="greeting && !answering" class="heart">
        <path d="M-32 -9C-49 -20 -34 -28 -32 -20C-26 -29 -17 -19 -32 -9Z" fill="#ff827c" stroke-width="1.5" />
      </g>
    </svg>
    <span v-if="(answering && count) || storm || (riding && count > 1)" class="count" :class="{ urgent: urgent || storm }">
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
svg { display: block; width: 100%; height: 100%; }
.breath { transform-origin: -12px 55px; animation: breathe 2.4s ease-in-out alternate infinite; }
.neck { transform-origin: 0 12px; animation: look 13s ease-in-out infinite; }
.sleeping .neck { animation: doze 4s ease-in-out alternate infinite; }
.scarf { transform-origin: -11px 18px; animation: flutter 3.2s ease-in-out alternate infinite; }
.wing { transform-origin: -15px 31px; animation: tuck 11s ease-in-out infinite; }
.waving .wing, .calling .wing { animation: wave .43s ease-in-out alternate 4; }
.calling .neck { animation: talk .74s ease-in-out alternate 4; }
.toe { transform-origin: -4px 54px; animation: tap 11s ease-in-out infinite; }
.celebrating .stance { animation: hop .56s ease-out 2; }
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
@keyframes breathe { to { transform: scaleY(1.035) rotate(1deg); } }
@keyframes look { 0%, 40%, 59%, 100% { transform: rotate(0); } 45%, 52% { transform: rotate(-9deg); } 83%, 88% { transform: rotate(5deg); } }
@keyframes doze { from { transform: translateY(5px) rotate(8deg); } to { transform: translateY(8px) rotate(11deg); } }
@keyframes flutter { to { transform: rotate(-9deg); } }
@keyframes tuck { 0%, 32%, 45%, 58%, 100% { transform: rotate(0); } 39%, 52% { transform: rotate(14deg); } }
@keyframes tap { 0%, 60%, 68%, 76%, 100% { transform: rotate(0); } 64%, 72% { transform: rotate(-14deg); } }
@keyframes talk { to { transform: rotate(-6deg); } }
@keyframes wave { to { transform: rotate(55deg); } }
@keyframes hop { 0%, 100% { transform: translateY(0); } 42% { transform: translateY(-7px); } }
@keyframes glint { to { transform: translateY(-3px) scale(.95); } }
@keyframes dissolve { 0%, 100% { opacity: 0; } 11%, 79% { opacity: 1; } }
@keyframes drop { from { opacity: 0; } 18% { opacity: 1; } to { opacity: 0; transform: translate(-5px, 23px); } }
@keyframes drift { 0%, 100% { opacity: 0; } 40%, 70% { opacity: 1; } 90%, 100% { transform: translateY(-5px); } }
@media (prefers-reduced-motion: reduce) {
  .desktop-pet, .desktop-pet * { animation: none !important; transition: none; }
}
</style>
