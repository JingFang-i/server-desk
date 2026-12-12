<script setup lang="ts">
// 机架指示灯与文字状态共用连接结果，不单独探测服务器。
defineProps<{ state?: "connected" | "connecting" | "disconnected" | "error" }>();
</script>

<template>
  <svg class="rack" :class="state" viewBox="0 0 320 180" fill="none" aria-hidden="true">
    <defs>
      <linearGradient id="rack-top" x1="0" y1="0" x2=".7" y2="1">
        <stop stop-color="#5686ca" />
        <stop offset=".58" stop-color="#305a99" />
        <stop offset="1" stop-color="#264a83" />
      </linearGradient>
      <linearGradient id="rack-front">
        <stop stop-color="#345d98" />
        <stop offset=".12" stop-color="#23457d" />
        <stop offset="1" stop-color="#183360" />
      </linearGradient>
      <linearGradient id="rack-side">
        <stop stop-color="#132749" />
        <stop offset="1" stop-color="#203b69" />
      </linearGradient>
      <pattern id="rack-grid" width="64" height="32" patternUnits="userSpaceOnUse">
        <path d="M0 16 32 0 64 16 32 32Z" stroke="#629cea" stroke-opacity=".15" stroke-width=".8" />
      </pattern>
      <g id="rack-unit" stroke-linejoin="round">
        <path d="M91 50v17q0 3 4 5l85 33q4 1.6 8 0l53-31q4-2 4-5V51" fill="url(#rack-side)" stroke="#4574b0" />
        <path d="M91 50v17q0 3 4 5l85 33 4 1V86Z" fill="url(#rack-front)" />
        <path d="M95 47 148 16q4-2 8 0l85 33q8 3 0 7l-53 30q-4 2-8 0L95 53q-8-3 0-6Z"
          fill="url(#rack-top)" stroke="#79b8ff" />
        <g transform="matrix(1 .388 0 1 91 51)">
          <rect x="9" y="6" width="66" height="10" rx="2.5" fill="#0d2243" stroke="#4d78b2" stroke-width=".6" />
          <path d="M15 9v4m4-4v4m4-4v4m4-4v4m4-4v4m4-4v4m4-4v4m4-4v4m4-4v4m4-4v4" stroke="#345589" stroke-width="1.8" />
          <circle cx="61" cy="11" r="2" fill="#5884c1" />
          <circle cx="68" cy="11" r="2" fill="currentColor" />
          <rect x="80" y="7" width="4" height="8" rx="2" fill="currentColor" />
        </g>
        <path d="M195 89v7m4-9v7m4-9v7m4-10v7m4-9v7m4-9v7m4-10v7m4-9v7m4-9v7m4-10v7m4-9v7" stroke="#0a203e" stroke-width="2" />
      </g>
    </defs>
    <path fill="url(#rack-grid)" d="M0 0h320v180H0z" />
    <g stroke="#579eff" stroke-opacity=".58">
      <path d="m-6 78 41 20h38l28 14m-69 51 89-45M191 146l34 17h47l53 26m-98-93 55 27h41M209 78l72-36h45" />
      <path d="m11 41 99 49m110 20 49 24h23M73 173l63-32m94-58 61-30h28" stroke-dasharray="3 4" />
    </g>
    <g fill="#83c8ff">
      <circle cx="35" cy="98" r="2" /><circle cx="65" cy="146" r="2.5" />
      <circle cx="272" cy="163" r="2" /><circle cx="281" cy="42" r="2.5" /><circle cx="292" cy="134" r="2" />
    </g>
    <path d="m77 124 73-42 109 42-73 43Z" fill="#091c39" stroke="#4d88d1" />
    <use href="#rack-unit" y="48" />
    <use href="#rack-unit" y="24" />
    <use href="#rack-unit" />
    <path d="m154 40 5 10-19 2m24 8 18 7" stroke="#aecfff" stroke-width="4" stroke-linecap="round" stroke-linejoin="round" />
  </svg>
</template>

<style scoped>
.rack { display: block; color: #8399bc; pointer-events: none; }
.rack.connected { color: var(--success); }
.rack.connecting { color: var(--accent); }
.rack.error { color: var(--danger); }
</style>
