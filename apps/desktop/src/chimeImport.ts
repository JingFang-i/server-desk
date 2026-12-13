// 仅在用户选文件时离线解码。保存的是规范化后的单声道采样，不发送文件名、路径、标签或原文件。
const RATE = 22050;
const SECONDS = 8;
const MAX_SIZE = 5 * 1024 * 1024;
const FORMAT_ERROR = "无法读取音频，请选择有效的 MP3 或 WAV 文件";

async function checkDuration(file: Blob) {
  // 先让媒体解码器只读元数据，避免把很长的压缩录音全部展开到内存。
  const url = URL.createObjectURL(file);
  const audio = new Audio();
  let timeout: number | undefined;
  try {
    const duration = await new Promise<number>((resolve, reject) => {
      timeout = window.setTimeout(() => reject(new Error("读取音频超时，请换一个文件")), 5000);
      audio.preload = "metadata";
      audio.onloadedmetadata = () => resolve(audio.duration);
      audio.onerror = () => reject(new Error(FORMAT_ERROR));
      audio.src = url;
    });
    if (!Number.isFinite(duration) || duration <= 0) throw new Error(FORMAT_ERROR);
    if (duration > 60) throw new Error("请导入 60 秒以内的音频");
  } finally {
    window.clearTimeout(timeout);
    audio.onerror = audio.onloadedmetadata = null;
    audio.removeAttribute("src");
    URL.revokeObjectURL(url);
  }
}

function encodeSamples(samples: Float32Array) {
  const pcm = new Uint8Array(samples.length * 2);
  const result = new DataView(pcm.buffer);
  let audible = false;
  samples.forEach((value, index) => {
    const sample = Math.round(Math.max(-1, Math.min(1, value)) * 32767);
    if (sample) audible = true;
    result.setInt16(index * 2, sample, true);
  });
  if (!audible) throw new Error("音频片段没有声音，请更换文件");
  let binary = "";
  for (let i = 0; i < pcm.length; i += 8192) {
    binary += String.fromCharCode(...pcm.subarray(i, i + 8192));
  }
  return btoa(binary);
}

export async function prepareChime(file: File) {
  if (!/\.(mp3|wav)$/i.test(file.name) || !file.size) throw new Error(FORMAT_ERROR);
  if (file.size > MAX_SIZE) throw new Error("音频文件不能超过 5 MB");
  const bytes = new Uint8Array(await file.slice(0, 12).arrayBuffer());
  const header = String.fromCharCode(...bytes);
  const wav = header.startsWith("RIFF") && header.endsWith("WAVE");
  const mp3 = header.startsWith("ID3") || (bytes[0] === 0xff && (bytes[1] & 0xe0) === 0xe0);
  if (!wav && !mp3) throw new Error(FORMAT_ERROR);
  // 系统文件选择器可能不返回 MIME 类型，按文件签名给本地预读指定格式。
  await checkDuration(file.slice(0, file.size, wav ? "audio/wav" : "audio/mpeg"));
  const context = new OfflineAudioContext(1, SECONDS * RATE, RATE);
  const decoded = await context.decodeAudioData(await file.arrayBuffer()).catch(() => null);
  if (!decoded || decoded.duration > 60) throw new Error(FORMAT_ERROR);
  const source = context.createBufferSource();
  source.buffer = decoded;
  const gain = context.createGain();
  // 较长素材在截点处淡出，避免爆音。
  if (decoded.duration > SECONDS) {
    gain.gain.setValueAtTime(1, SECONDS - 0.05);
    gain.gain.linearRampToValueAtTime(0, SECONDS);
  }
  source.connect(gain).connect(context.destination);
  source.start();
  const audio = await context.startRendering();
  return encodeSamples(audio.getChannelData(0).subarray(0, decoded.length));
}
