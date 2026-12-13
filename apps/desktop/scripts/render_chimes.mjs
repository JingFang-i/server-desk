// 仅在调整提示音时运行，构建和播放直接使用生成的 WAV。
// 在 apps/desktop 下执行 NODE_PATH="$(npm root -g)" node scripts/render_chimes.mjs
import { mkdir, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";

const { chromium } = createRequire(import.meta.url)("playwright");
const output = new URL("../src-tauri/assets/chimes/", import.meta.url);
const sampleRate = 44100;

// 沿用原有 Web Audio 波形、频率、起始时间、时长与峰值增益。自行车铃单独使用原始录音。
const chimes = {
  dingdong: [
    { type: "sine", freq: 1174.66, offset: 0, dur: 0.18, gain: 0.22 },
    { type: "sine", freq: 1567.98, offset: 0.18, dur: 0.18, gain: 0.22 },
    { type: "sine", freq: 1174.66, offset: 0.36, dur: 0.18, gain: 0.22 },
  ],
  coin: [
    { type: "square", freq: 987.77, offset: 0, dur: 0.09, gain: 0.16 },
    { type: "square", freq: 1318.51, offset: 0.09, dur: 0.4, gain: 0.16 },
  ],
  scifi: [
    { type: "sawtooth", freq: 320, freqTo: 1250, offset: 0, dur: 0.3, gain: 0.14 },
    { type: "sawtooth", freq: 420, freqTo: 1680, offset: 0.28, dur: 0.34, gain: 0.14 },
  ],
  bubble: [
    { type: "sine", freq: 580, freqTo: 940, offset: 0, dur: 0.1, gain: 0.22 },
    { type: "sine", freq: 700, freqTo: 1120, offset: 0.13, dur: 0.1, gain: 0.22 },
    { type: "sine", freq: 520, freqTo: 860, offset: 0.27, dur: 0.12, gain: 0.22 },
  ],
  tada: [
    { type: "triangle", freq: 1046.5, offset: 0, dur: 0.45, gain: 0.14 },
    { type: "triangle", freq: 1318.5, offset: 0, dur: 0.45, gain: 0.12 },
    { type: "sine", freq: 1567.98, freqTo: 2093, offset: 0.12, dur: 0.4, gain: 0.16 },
  ],
};

async function render({ tones, sampleRate }) {
  // 包络结束后 20 毫秒停止振荡器，再留 20 毫秒静音。
  const duration = Math.max(...tones.map(t => t.offset + t.dur)) + 0.04;
  const context = new OfflineAudioContext(1, Math.round(duration * sampleRate), sampleRate);
  for (const t of tones) {
    const osc = context.createOscillator();
    const gain = context.createGain();
    osc.type = t.type;
    osc.frequency.setValueAtTime(t.freq, t.offset);
    if (t.freqTo !== undefined) {
      osc.frequency.exponentialRampToValueAtTime(t.freqTo, t.offset + t.dur);
    }
    gain.gain.setValueAtTime(0.0001, t.offset);
    gain.gain.exponentialRampToValueAtTime(t.gain, t.offset + 0.02);
    gain.gain.exponentialRampToValueAtTime(0.0001, t.offset + t.dur);
    osc.connect(gain);
    gain.connect(context.destination);
    osc.start(t.offset);
    osc.stop(t.offset + t.dur + 0.02);
  }
  return Array.from((await context.startRendering()).getChannelData(0));
}

// 单声道 16 位 PCM，保持原始相对音量。
function encodeWav(samples) {
  const wav = Buffer.alloc(44 + samples.length * 2);
  wav.write("RIFF", 0);
  wav.writeUInt32LE(wav.length - 8, 4);
  wav.write("WAVEfmt ", 8);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(1, 22);
  wav.writeUInt32LE(sampleRate, 24);
  wav.writeUInt32LE(sampleRate * 2, 28);
  wav.writeUInt16LE(2, 32);
  wav.writeUInt16LE(16, 34);
  wav.write("data", 36);
  wav.writeUInt32LE(wav.length - 44, 40);
  samples.forEach((value, i) => wav.writeInt16LE(Math.round(value * 32767), 44 + i * 2));
  return wav;
}

const browser = await chromium.launch({ args: ["--mute-audio"] });
try {
  const page = await browser.newPage({ offline: true });
  await mkdir(output, { recursive: true });
  for (const [name, tones] of Object.entries(chimes)) {
    const samples = await page.evaluate(render, { tones, sampleRate });
    const peak = samples.reduce((max, value) => Math.max(max, Math.abs(value)), 0);
    if (!(peak > 0 && peak < 1)) throw new Error(`${name} 的峰值异常，请检查音符和增益`);
    await writeFile(new URL(`${name}.wav`, output), encodeWav(samples));
  }
} finally {
  await browser.close();
}
