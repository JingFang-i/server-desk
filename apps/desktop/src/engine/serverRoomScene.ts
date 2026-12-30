// ServerDesk 3D 机房核心渲染引擎（纯 TypeScript，完全脱离 Vue 响应式）。
// 遵循 ui-ux-pro-max Three.js 最佳实践：
// - ResizeObserver 容器级响应 + camera.aspect/updateProjectionMatrix
// - setAnimationLoop 驱动 + visibilitychange 后台停帧
// - 单帧仅调用一次 clock.getDelta()
// - 实时监听 prefers-reduced-motion
// - 共享几何体 + InstancedMesh 脉冲粒子 + 完整 dispose() 释放显存
import {
  ACESFilmicToneMapping,
  AdditiveBlending,
  AmbientLight,
  BoxGeometry,
  BufferGeometry,
  CanvasTexture,
  CatmullRomCurve3,
  Color,
  CylinderGeometry,
  DirectionalLight,
  DoubleSide,
  EdgesGeometry,
  Float32BufferAttribute,
  FogExp2,
  Group,
  IcosahedronGeometry,
  InstancedMesh,
  Line,
  LineBasicMaterial,
  LineDashedMaterial,
  LineSegments,
  MathUtils,
  Matrix4,
  Mesh,
  MeshBasicMaterial,
  MeshStandardMaterial,
  Object3D,
  PerspectiveCamera,
  PlaneGeometry,
  PointLight,
  Quaternion,
  Raycaster,
  SRGBColorSpace,
  Scene,
  SphereGeometry,
  Sprite,
  SpriteMaterial,
  TorusGeometry,
  TubeGeometry,
  Vector2,
  Vector3,
  WebGLRenderer,
} from "three";
import type { GridConnState, GridGroup, GridHealthInfo } from "../components/ServerOpticalGrid.vue";
import type { StageMode } from "../stores/spatial";
import { PatrolPelican, type PelicanPhase, type PelicanTarget, type PelicanTone } from "./patrolPelican";

export interface ProjectedAnchor {
  x: number;
  y: number;
  scale: number;
  visible: boolean;
  /** 面板面向镜头的水平压缩感，保证卡片贴合 3D 机柜透视 */
  width: number;
  height: number;
  zIndex: number;
  opacity: number;
}

export interface ProjectedRackLabel {
  key: string;
  x: number;
  y: number;
  scale: number;
  visible: boolean;
  zIndex: number;
}

export interface ProjectedBladeLabel {
  serverId: string;
  rackKey: string;
  x: number;
  y: number;
  width: number;
  height: number;
  scale: number;
  visible: boolean;
  zIndex: number;
  opacity: number;
  /** 相对于镜头的偏转角（用于极轻微透视贴合） */
  yawDeg: number;
  pulled: boolean;
}

export interface ProjectedPelican {
  x: number;
  y: number;
  visible: boolean;
  phase: PelicanPhase;
  tone: PelicanTone;
  serverId: string | null;
  rackKey: string | null;
  serverName: string;
  statusText: string;
}

export interface ProjectedFrame {
  width: number;
  height: number;
  staticChanged: boolean;
  nexus: { x: number; y: number; coreX: number; coreY: number; visible: boolean; scale: number };
  pelican: ProjectedPelican;
  racks: ProjectedRackLabel[];
  blades: ProjectedBladeLabel[];
}

export interface PulseSignal {
  serverId: string;
  tone: "mcp" | "warn" | "danger";
  active: boolean;
}

export interface SceneSnapshot {
  mode: StageMode;
  groups: GridGroup[];
  connMap: Record<string, GridConnState>;
  healthMap: Record<string, GridHealthInfo>;
  selectedId: string | null;
  highlightedId: string | null;
  approvalCount: number;
  approvalServerIds: string[];
  pulses: PulseSignal[];
  focusedGroupKey: string | null;
  patrolCheckingId: string | null;
  inspectorOpen: boolean;
}

interface RackRuntime {
  key: string;
  group: Group;
  labelAnchor: Object3D;
  targetPos: Vector3;
  homePos: Vector3;
  homeYaw: number;
  worldCenter: Vector3;
  rackHeight: number;
  frameEdgeMat: LineBasicMaterial;
  yaw: number;
  isEmpty: boolean;
  slots: number;
  blades: BladeRuntime[];
}

interface BladeRuntime {
  serverId: string;
  serverName: string;
  serverHost: string;
  serverPort: number;
  rackKey: string;
  drawer: Group;
  baseZ: number;
  pullOffset: number;
  frontAnchor: Object3D;
  frontLabelMesh: Mesh;
  labelCanvas: HTMLCanvasElement;
  labelTex: CanvasTexture;
  labelMat: MeshStandardMaterial;
  labelSig: string;
  fiberStartLocal: Vector3;
  fiberStartWorld: Vector3;
  portMesh: Mesh;
  ledMat: MeshBasicMaterial;
  edgeMat: LineBasicMaterial;
  sideGlowMat: MeshBasicMaterial;
  railGlowMat: MeshBasicMaterial;
  chassisMat: MeshStandardMaterial;
  fiberCurve: CatmullRomCurve3 | null;
  fiberSolid: Mesh | null;
  fiberGlow: Mesh | null;
  fiberSolidMat: MeshBasicMaterial | null;
  fiberGlowMat: MeshBasicMaterial | null;
  fiberDashed: Line | null;
  fiberDashedMat: LineDashedMaterial | null;
  portWorldPos: Vector3;
  nexusPortPos: Vector3;
  connectorMesh: Mesh | null;
  connectorMat: MeshStandardMaterial | null;
  connState: GridConnState;
  highLoad: boolean;
  selected: boolean;
  highlighted: boolean;
  pulsing: boolean;
  pulseTone: "mcp" | "warn" | "danger";
  baseYaw: number;
}

interface RackSlotPlan {
  key: string;
  label: string;
  count: number;
  pos: Vector3;
  yaw: number;
  servers: GridGroup["servers"];
  isEmpty: boolean;
}

const MAX_BLADES_PER_RACK = 6;
const MAX_PULSES = 48;
const NEXUS_CENTER = new Vector3(0, 1.02, 2.35);
const ARC_STEP = 2.58; // 机柜宽 2.22 + 紧凑缝隙 0.36
const ARC_CENTER_Z = 2.45;

const COLOR_CYAN = new Color("#5ce1ff");
const COLOR_ICE = new Color("#a5f3fc");
const COLOR_GREEN = new Color("#34d399");
const COLOR_AMBER = new Color("#ffbe5c");
const COLOR_RED = new Color("#ff4d6a");
const COLOR_DIM = new Color("#3f5069");
const COLOR_OFF_LINE = new Color("#3a4e6b");
const COLOR_CONNECTING = new Color("#38bdf8");

const SOFTWARE_RENDERER_RE = /swiftshader|llvmpipe|softpipe|software|microsoft basic render|mesa offscreen/i;

function detectSoftwareRenderer(): boolean {
  try {
    const probe = document.createElement("canvas");
    probe.width = 1;
    probe.height = 1;
    const gl = (probe.getContext("webgl2") || probe.getContext("webgl")) as WebGLRenderingContext | null;
    if (!gl) return true;
    const ext = gl.getExtension("WEBGL_debug_renderer_info");
    const raw = ext
      ? String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) || "")
      : String(gl.getParameter(gl.RENDERER) || "");
    gl.getExtension("WEBGL_lose_context")?.loseContext();
    return SOFTWARE_RENDERER_RE.test(raw);
  } catch {
    return false;
  }
}

function createFloorGridTexture(): CanvasTexture {
  const size = 1024;
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d")!;

  ctx.clearRect(0, 0, size, size);

  // 微弱径向地面反光氛围
  const bgGrad = ctx.createRadialGradient(size / 2, size / 2, 20, size / 2, size / 2, size * 0.48);
  bgGrad.addColorStop(0, "rgba(28, 72, 128, 0.24)");
  bgGrad.addColorStop(0.45, "rgba(12, 28, 54, 0.14)");
  bgGrad.addColorStop(1, "rgba(4, 8, 17, 0)");
  ctx.fillStyle = bgGrad;
  ctx.fillRect(0, 0, size, size);

  // 透视细网格
  const step = size / 24;
  ctx.lineWidth = 1;
  ctx.strokeStyle = "rgba(92, 168, 255, 0.24)";
  for (let i = 0; i <= 24; i++) {
    const p = i * step;
    ctx.beginPath();
    ctx.moveTo(p, 0);
    ctx.lineTo(p, size);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(0, p);
    ctx.lineTo(size, p);
    ctx.stroke();
  }

  // 次级主网格强调
  ctx.lineWidth = 1.6;
  ctx.strokeStyle = "rgba(116, 204, 255, 0.34)";
  for (let i = 0; i <= 24; i += 4) {
    const p = i * step;
    ctx.beginPath();
    ctx.moveTo(p, 0);
    ctx.lineTo(p, size);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(0, p);
    ctx.lineTo(size, p);
    ctx.stroke();
  }

  // 边缘径向淡出遮罩
  ctx.globalCompositeOperation = "destination-in";
  const mask = ctx.createRadialGradient(size / 2, size / 2, size * 0.12, size / 2, size / 2, size * 0.49);
  mask.addColorStop(0, "rgba(255,255,255,1)");
  mask.addColorStop(0.6, "rgba(255,255,255,0.72)");
  mask.addColorStop(1, "rgba(255,255,255,0)");
  ctx.fillStyle = mask;
  ctx.fillRect(0, 0, size, size);
  ctx.globalCompositeOperation = "source-over";

  const tex = new CanvasTexture(canvas);
  tex.colorSpace = SRGBColorSpace;
  tex.needsUpdate = true;
  return tex;
}

function createGlowSpriteTexture(inner = "rgba(165, 243, 252, 1)", mid = "rgba(56, 189, 248, 0.42)"): CanvasTexture {
  const size = 256;
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d")!;
  const grad = ctx.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
  grad.addColorStop(0, inner);
  grad.addColorStop(0.28, mid);
  grad.addColorStop(0.62, "rgba(38, 128, 220, 0.10)");
  grad.addColorStop(1, "rgba(0, 0, 0, 0)");
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, size, size);
  const tex = new CanvasTexture(canvas);
  tex.colorSpace = SRGBColorSpace;
  tex.needsUpdate = true;
  return tex;
}

function createVentTexture(): CanvasTexture {
  const w = 256;
  const h = 64;
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = "#141d2d";
  ctx.fillRect(0, 0, w, h);

  // 拉丝横向金属微纹
  for (let y = 0; y < h; y += 2) {
    ctx.fillStyle = y % 4 === 0 ? "rgba(255,255,255,0.03)" : "rgba(0,0,0,0.08)";
    ctx.fillRect(0, y, w, 1);
  }
  // 散热孔阵列
  ctx.fillStyle = "#060b14";
  for (let row = 0; row < 2; row++) {
    for (let x = 14; x < w - 18; x += 14) {
      ctx.fillRect(x, 14 + row * 22, 8, 12);
    }
  }
  const tex = new CanvasTexture(canvas);
  tex.colorSpace = SRGBColorSpace;
  tex.needsUpdate = true;
  return tex;
}

function createFrontPlateTexture(): CanvasTexture {
  const w = 512;
  const h = 128;
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d")!;

  const grad = ctx.createLinearGradient(0, 0, w, h);
  grad.addColorStop(0, "#1d2a40");
  grad.addColorStop(0.5, "#152033");
  grad.addColorStop(1, "#0f1828");
  ctx.fillStyle = grad;
  ctx.fillRect(0, 0, w, h);

  // 左侧密集散热格栅
  ctx.fillStyle = "#09101c";
  for (let x = 22; x < 180; x += 10) {
    ctx.fillRect(x, 26, 5, 76);
  }
  // 右侧微光饰条槽
  ctx.strokeStyle = "rgba(120, 195, 255, 0.25)";
  ctx.lineWidth = 2;
  ctx.strokeRect(10, 10, w - 20, h - 20);
  // 顶部高光倒角
  ctx.fillStyle = "rgba(186, 224, 255, 0.16)";
  ctx.fillRect(10, 10, w - 20, 3);

  const tex = new CanvasTexture(canvas);
  tex.colorSpace = SRGBColorSpace;
  tex.needsUpdate = true;
  return tex;
}

function roundRectPath(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number) {
  const rad = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + rad, y);
  ctx.arcTo(x + w, y, x + w, y + h, rad);
  ctx.arcTo(x + w, y + h, x, y + h, rad);
  ctx.arcTo(x, y + h, x, y, rad);
  ctx.arcTo(x, y, x + w, y, rad);
  ctx.closePath();
}

function fitText(ctx: CanvasRenderingContext2D, text: string, maxWidth: number): string {
  if (ctx.measureText(text).width <= maxWidth) return text;
  let cut = text;
  while (cut.length > 1 && ctx.measureText(`${cut}…`).width > maxWidth) {
    cut = cut.slice(0, -1);
  }
  return `${cut}…`;
}

function drawBladeSticker(
  canvas: HTMLCanvasElement,
  params: {
    name: string;
    addr: string;
    state: GridConnState;
    highLoad: boolean;
    selected: boolean;
    highlighted: boolean;
    pulsing: boolean;
    hoveredSwitch: boolean;
  },
) {
  const w = canvas.width;
  const h = canvas.height;
  const ctx = canvas.getContext("2d")!;
  ctx.clearRect(0, 0, w, h);

  const isDanger = params.state === "error" || params.highLoad;
  const isOnline = params.state === "connected";
  const isConnecting = params.state === "connecting";
  const isFocused = params.selected || params.highlighted;

  // 贴合机箱前挡板的深色拉丝标签底
  const bg = ctx.createLinearGradient(0, 0, w, h);
  if (isDanger) {
    bg.addColorStop(0, "#2a1420");
    bg.addColorStop(0.6, "#180f1a");
    bg.addColorStop(1, "#120c16");
  } else if (isFocused) {
    bg.addColorStop(0, "#193556");
    bg.addColorStop(0.55, "#10243d");
    bg.addColorStop(1, "#0b1a2e");
  } else if (isOnline) {
    bg.addColorStop(0, "#152b40");
    bg.addColorStop(0.6, "#0f1e30");
    bg.addColorStop(1, "#0b1726");
  } else {
    bg.addColorStop(0, "#182436");
    bg.addColorStop(0.6, "#111b2a");
    bg.addColorStop(1, "#0d1522");
  }
  roundRectPath(ctx, 3, 3, w - 6, h - 6, 16);
  ctx.fillStyle = bg;
  ctx.fill();

  // 细拉丝横纹增强物理金属贴牌质感
  ctx.save();
  roundRectPath(ctx, 3, 3, w - 6, h - 6, 16);
  ctx.clip();
  ctx.fillStyle = "rgba(255, 255, 255, 0.022)";
  for (let y = 8; y < h; y += 6) ctx.fillRect(0, y, w, 1);
  // 顶部高光倒角
  ctx.fillStyle = isFocused ? "rgba(186, 234, 255, 0.34)" : "rgba(186, 224, 255, 0.16)";
  ctx.fillRect(0, 3, w, 3);
  ctx.restore();

  // 外边框状态描边
  roundRectPath(ctx, 3, 3, w - 6, h - 6, 16);
  ctx.lineWidth = isFocused || isDanger ? 4 : 2.5;
  ctx.strokeStyle = isDanger
    ? "rgba(255, 86, 114, 0.92)"
    : isFocused
      ? "rgba(114, 214, 255, 0.94)"
      : params.pulsing
        ? "rgba(148, 236, 255, 0.92)"
        : isOnline
          ? "rgba(74, 222, 128, 0.56)"
          : "rgba(132, 180, 232, 0.28)";
  ctx.stroke();

  // 左侧垂直状态 LED 灯条
  const ledColor = isDanger
    ? "#ff4d6a"
    : isOnline
      ? "#4ade80"
      : isConnecting
        ? "#38bdf8"
        : "#556882";
  ctx.save();
  if (isDanger || isOnline || isConnecting) {
    ctx.shadowColor = ledColor;
    ctx.shadowBlur = 16;
  }
  roundRectPath(ctx, 26, 36, 16, h - 72, 8);
  ctx.fillStyle = ledColor;
  ctx.fill();
  ctx.restore();

  // 中部：服务器名称 + 等宽 IP:Port
  const textX = 64;
  const maxTextW = w * 0.74 - textX - 18;
  ctx.textBaseline = "middle";

  ctx.font = '700 40px "Inter", -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", "Noto Sans CJK SC", "WenQuanYi Micro Hei", sans-serif';
  ctx.fillStyle = "#f4f8ff";
  ctx.fillText(fitText(ctx, params.name, maxTextW), textX, h * 0.37);

  ctx.font = '500 26px "JetBrains Mono", ui-monospace, "SF Mono", "Cascadia Mono", Consolas, Menlo, "DejaVu Sans Mono", monospace';
  ctx.fillStyle = isDanger ? "#ffb4c0" : isFocused ? "#b8e2ff" : "#9db6d4";
  ctx.fillText(fitText(ctx, params.addr, maxTextW), textX, h * 0.70);

  // 右侧：内嵌物理拨动开关（与 UV 点击区 u∈[0.76, 0.97], v∈[0.18, 0.82] 严格对应）
  const swW = 114;
  const swH = 58;
  const swX = w - 34 - swW;
  const swY = (h - swH) / 2;

  if (params.hoveredSwitch) {
    roundRectPath(ctx, swX - 6, swY - 6, swW + 12, swH + 12, (swH + 12) / 2);
    ctx.strokeStyle = "rgba(154, 224, 255, 0.72)";
    ctx.lineWidth = 3;
    ctx.stroke();
  }

  ctx.save();
  roundRectPath(ctx, swX, swY, swW, swH, swH / 2);
  if (isOnline) {
    const sg = ctx.createLinearGradient(swX, swY, swX + swW, swY + swH);
    sg.addColorStop(0, "#22c55e");
    sg.addColorStop(1, "#16a34a");
    ctx.fillStyle = sg;
    ctx.shadowColor = "rgba(34, 197, 94, 0.8)";
    ctx.shadowBlur = 18;
    ctx.fill();
  } else if (isConnecting) {
    ctx.fillStyle = "#0ea5e9";
    ctx.shadowColor = "rgba(56, 189, 248, 0.8)";
    ctx.shadowBlur = 16;
    ctx.fill();
  } else if (isDanger) {
    ctx.fillStyle = "rgba(74, 22, 34, 0.96)";
    ctx.fill();
  } else {
    ctx.fillStyle = "rgba(26, 38, 56, 0.96)";
    ctx.fill();
  }
  ctx.restore();

  roundRectPath(ctx, swX, swY, swW, swH, swH / 2);
  ctx.lineWidth = 2.5;
  ctx.strokeStyle = isOnline
    ? "rgba(187, 247, 208, 0.9)"
    : isConnecting
      ? "rgba(186, 230, 253, 0.9)"
      : isDanger
        ? "rgba(255, 91, 115, 0.82)"
        : "rgba(148, 178, 214, 0.42)";
  ctx.stroke();

  // 拨动圆钮
  const knobR = 21;
  const knobOn = isOnline || isConnecting;
  const knobX = knobOn ? swX + swW - 8 - knobR : swX + 8 + knobR;
  const knobY = swY + swH / 2;
  ctx.beginPath();
  ctx.arc(knobX, knobY, knobR, 0, Math.PI * 2);
  ctx.fillStyle = knobOn ? "#ffffff" : "#cbd5e1";
  ctx.fill();
}

export class ServerRoomScene {
  private canvas: HTMLCanvasElement;
  private container: HTMLElement;
  private renderer: WebGLRenderer;
  private scene: Scene;
  private camera: PerspectiveCamera;
  private resizeObserver: ResizeObserver;
  private lastFrameTimeMs = 0;
  private lastRenderMs = 0;
  private isLinux = /Linux|X11/i.test(navigator.platform);
  private isSoftwareRenderer = false;
  public readonly perfTier: "full" | "lite";
  private contextLost = false;
  private raycaster = new Raycaster();
  private pointerNdc = new Vector2();
  private tmpVec = new Vector3();
  private tmpVec2 = new Vector3();
  private tmpRel = new Vector3();
  private tmpTargetPos = new Vector3();
  private tmpNexusAnchor = new Vector3();
  private tmpLocalPt = new Vector3();
  private tmpMat = new Matrix4();
  private tmpQuat = new Quaternion();
  private tmpScale = new Vector3();

  private rackRoot = new Group();
  private fiberRoot = new Group();
  private nexusGroup = new Group();
  private nexusCoreMesh!: Mesh;
  private nexusHitMesh!: Mesh;
  private nexusWireMesh!: LineSegments;
  private nexusOuterWire!: Mesh;
  private nexusRing1!: Mesh;
  private nexusRing2!: Mesh;
  private nexusGlowSprite!: Sprite;
  private nexusFlareSprite!: Sprite;
  private nexusLight!: PointLight;
  private nexusCoreMat!: MeshBasicMaterial;
  private nexusWireMat!: LineBasicMaterial;
  private nexusOuterWireMat!: MeshBasicMaterial;
  private nexusRingMat!: MeshBasicMaterial;
  private nexusGlowMat!: SpriteMaterial;
  private nexusFlareMat!: SpriteMaterial;

  // 共享几何体与材质（禁止每帧分配）
  private sharedGeos: BufferGeometry[] = [];
  private sharedMats: (MeshStandardMaterial | MeshBasicMaterial | LineBasicMaterial | SpriteMaterial)[] = [];
  private sharedTextures: CanvasTexture[] = [];

  private rackMetalMat!: MeshStandardMaterial;
  private rackDarkMat!: MeshStandardMaterial;
  private bladeBodyMat!: MeshStandardMaterial;
  private bladeFrontMat!: MeshStandardMaterial;
  private bladeSideMat!: MeshStandardMaterial;
  private railMat!: MeshStandardMaterial;

  private postGeo!: BoxGeometry;
  private beamGeo!: BoxGeometry;
  private shelfGeo!: BoxGeometry;
  private capGeo!: BoxGeometry;
  private bladeBoxGeo!: BoxGeometry;
  private bladeFrontGeo!: BoxGeometry;
  private bladeLabelGeo!: PlaneGeometry;
  private bladeEdgeGeo!: EdgesGeometry;
  private portGeo!: CylinderGeometry;
  private ledGeo!: BoxGeometry;
  private sideGlowGeo!: BoxGeometry;
  private railGeo!: BoxGeometry;
  private connectorGeo!: CylinderGeometry;
  private pulseMesh!: InstancedMesh;
  private pulseGeo!: SphereGeometry;
  private pulseMat!: MeshBasicMaterial;
  private patrolPelican!: PatrolPelican;
  private pelicanTargets: PelicanTarget[] = [];
  private tmpFrontNormal = new Vector3();

  // 动态对象（每次重建分组时 dispose）
  private racks: RackRuntime[] = [];
  private dynamicGeos: BufferGeometry[] = [];
  private dynamicMats: (MeshStandardMaterial | MeshBasicMaterial | LineBasicMaterial | LineDashedMaterial)[] = [];
  private dynamicTextures: CanvasTexture[] = [];
  private rackSignature = "";
  private hoveredSwitchBladeId: string | null = null;
  private lastFocusedKey: string | null = null;
  private maxAnisotropy = 4;
  private arcSpanWidth = 6.2;
  private arcCenterDepth = -2.2;

  // 交互与镜头状态
  private mode: StageMode = "locked";
  private snapshot: SceneSnapshot = {
    mode: "locked",
    groups: [],
    connMap: {},
    healthMap: {},
    selectedId: null,
    highlightedId: null,
    approvalCount: 0,
    approvalServerIds: [],
    pulses: [],
    focusedGroupKey: null,
    patrolCheckingId: null,
    inspectorOpen: true,
  };
  private orbitYaw = 0.0;
  private orbitPitch = 0.0;
  private orbitZoom = 1.0;
  private targetOrbitYaw = 0.0;
  private targetOrbitPitch = 0.0;
  private targetOrbitZoom = 1.0;
  private pointerParallaxX = 0;
  private pointerParallaxY = 0;
  private currentParallaxX = 0;
  private currentParallaxY = 0;
  private cameraTarget = new Vector3(0, 1.45, 0);
  private desiredCameraPos = new Vector3(0.4, 3.85, 11.4);
  private desiredCameraTarget = new Vector3(0.25, 1.45, 0);
  private dragState: { active: boolean; pointerId: number; lastX: number; lastY: number; moved: boolean } = {
    active: false,
    pointerId: -1,
    lastX: 0,
    lastY: 0,
    moved: false,
  };

  private reducedMotionQuery: MediaQueryList;
  private reducedMotion = false;
  private elapsed = 0;
  private disposed = false;
  private loopRunning = false;
  private width = 1280;
  private height = 800;
  private lastPelicanVisible = false;
  private dirtyProjection = true;
  private pulsePhases = new Float32Array(MAX_PULSES);

  private onProjected: (frame: ProjectedFrame) => void;
  private onSelectBlade: (serverId: string, rackKey: string) => void;
  private onToggleBlade: (serverId: string) => void;
  private onFocusRack: (rackKey: string) => void;
  private onClearFocus: () => void;
  private onClickNexus?: () => void;
  private onClickPelican?: (serverId: string, rackKey: string) => void;
  private onContextLost?: () => void;
  private onContextRestored?: () => void;

  constructor(options: {
    canvas: HTMLCanvasElement;
    container: HTMLElement;
    onProjected: (frame: ProjectedFrame) => void;
    onSelectBlade: (serverId: string, rackKey: string) => void;
    onToggleBlade: (serverId: string) => void;
    onFocusRack: (rackKey: string) => void;
    onClearFocus: () => void;
    onClickNexus?: () => void;
    onClickPelican?: (serverId: string, rackKey: string) => void;
    onContextLost?: () => void;
    onContextRestored?: () => void;
  }) {
    this.canvas = options.canvas;
    this.container = options.container;
    this.onProjected = options.onProjected;
    this.onSelectBlade = options.onSelectBlade;
    this.onToggleBlade = options.onToggleBlade;
    this.onFocusRack = options.onFocusRack;
    this.onClearFocus = options.onClearFocus;
    this.onClickNexus = options.onClickNexus;
    this.onClickPelican = options.onClickPelican;
    this.onContextLost = options.onContextLost;
    this.onContextRestored = options.onContextRestored;

    this.isSoftwareRenderer = detectSoftwareRenderer();
    this.perfTier = this.isSoftwareRenderer || this.isLinux ? "lite" : "full";

    this.renderer = new WebGLRenderer({
      canvas: this.canvas,
      antialias: !this.isSoftwareRenderer,
      alpha: true,
      powerPreference: this.perfTier === "lite" ? "low-power" : "high-performance",
    });
    this.maxAnisotropy = this.perfTier === "lite" ? 1 : Math.min(4, this.renderer.capabilities.getMaxAnisotropy() || 1);
    this.renderer.setPixelRatio(
      this.perfTier === "lite" ? 1 : Math.min(window.devicePixelRatio || 1, 1.75),
    );
    this.renderer.toneMapping = ACESFilmicToneMapping;
    this.renderer.toneMappingExposure = 1.18;
    this.renderer.outputColorSpace = SRGBColorSpace;
    this.renderer.setClearColor(0x000000, 0);

    this.scene = new Scene();
    this.scene.fog = new FogExp2("#050b16", 0.036);

    const rect = this.container.getBoundingClientRect();
    this.width = Math.max(1, rect.width || window.innerWidth);
    this.height = Math.max(1, rect.height || window.innerHeight);
    this.camera = new PerspectiveCamera(39, this.width / this.height, 0.1, 140);
    this.camera.position.copy(this.desiredCameraPos);
    this.camera.lookAt(this.cameraTarget);
    this.renderer.setSize(this.width, this.height, false);

    this.reducedMotionQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
    this.reducedMotion = this.reducedMotionQuery.matches;
    this.reducedMotionQuery.addEventListener("change", this.handleReducedMotionChange);

    for (let i = 0; i < MAX_PULSES; i++) {
      this.pulsePhases[i] = (i * 0.37) % 1;
    }

    this.initSharedAssets();
    this.initLighting();
    this.initFloor();
    this.initNexus();
    this.initPulsePool();
    this.patrolPelican = new PatrolPelican(this.scene);

    this.scene.add(this.rackRoot);
    this.scene.add(this.fiberRoot);

    this.resizeObserver = new ResizeObserver((entries) => {
      const cr = entries[0]?.contentRect;
      if (!cr || cr.width < 2 || cr.height < 2) return;
      this.width = cr.width;
      this.height = cr.height;
      this.camera.aspect = this.width / this.height;
      this.camera.updateProjectionMatrix();
      this.renderer.setSize(this.width, this.height, false);
      this.dirtyProjection = true;
      this.renderOnce();
    });
    this.resizeObserver.observe(this.container);

    document.addEventListener("visibilitychange", this.handleVisibilityChange);
    this.canvas.addEventListener("webglcontextlost", this.handleContextLost, false);
    this.canvas.addEventListener("webglcontextrestored", this.handleContextRestored, false);
    this.canvas.addEventListener("pointerdown", this.handlePointerDown);
    window.addEventListener("pointermove", this.handlePointerMove);
    window.addEventListener("pointerup", this.handlePointerUp);
    window.addEventListener("pointercancel", this.handlePointerUp);
    this.canvas.addEventListener("wheel", this.handleWheel, { passive: false });

    if (this.reducedMotion) this.renderOnce();
    else this.startLoop();
  }

  private initSharedAssets() {
    const floorTex = createFloorGridTexture();
    const ventTex = createVentTexture();
    const frontTex = createFrontPlateTexture();
    const glowTex = createGlowSpriteTexture();
    const flareTex = createGlowSpriteTexture("rgba(235, 252, 255, 1)", "rgba(92, 225, 255, 0.72)");
    this.sharedTextures.push(floorTex, ventTex, frontTex, glowTex, flareTex);

    this.rackMetalMat = new MeshStandardMaterial({
      color: "#2c3d55",
      metalness: 0.62,
      roughness: 0.34,
      emissive: "#0d1a2c",
      emissiveIntensity: 0.42,
    });
    this.rackDarkMat = new MeshStandardMaterial({
      color: "#121d2e",
      metalness: 0.48,
      roughness: 0.52,
    });
    this.bladeBodyMat = new MeshStandardMaterial({
      color: "#334763",
      metalness: 0.6,
      roughness: 0.32,
      map: ventTex,
      emissive: "#0b1a2e",
      emissiveIntensity: 0.35,
    });
    this.bladeFrontMat = new MeshStandardMaterial({
      color: "#3b5272",
      metalness: 0.58,
      roughness: 0.26,
      map: frontTex,
      emissive: "#102238",
      emissiveIntensity: 0.45,
    });
    this.bladeSideMat = new MeshStandardMaterial({
      color: "#3d5473",
      metalness: 0.68,
      roughness: 0.26,
      map: ventTex,
    });
    this.railMat = new MeshStandardMaterial({
      color: "#6b88ad",
      metalness: 0.78,
      roughness: 0.24,
      emissive: "#162d49",
      emissiveIntensity: 0.3,
    });
    this.sharedMats.push(
      this.rackMetalMat,
      this.rackDarkMat,
      this.bladeBodyMat,
      this.bladeFrontMat,
      this.bladeSideMat,
      this.railMat,
    );

    // 共享机柜与刀片几何体（宽 2.02，高随槽位动态缩放）
    this.postGeo = new BoxGeometry(0.11, 1, 0.11);
    this.beamGeo = new BoxGeometry(2.14, 0.08, 0.09);
    this.shelfGeo = new BoxGeometry(1.94, 0.03, 1.18);
    this.capGeo = new BoxGeometry(2.22, 0.14, 1.38);
    this.bladeBoxGeo = new BoxGeometry(1.88, 0.42, 1.12);
    this.bladeFrontGeo = new BoxGeometry(1.9, 0.44, 0.05);
    this.bladeLabelGeo = new PlaneGeometry(1.84, 0.39);
    this.bladeEdgeGeo = new EdgesGeometry(new BoxGeometry(1.92, 0.45, 1.16));
    this.portGeo = new CylinderGeometry(0.055, 0.055, 0.12, 12);
    this.portGeo.rotateZ(Math.PI / 2);
    this.ledGeo = new BoxGeometry(0.045, 0.24, 0.02);
    this.sideGlowGeo = new BoxGeometry(0.03, 0.1, 1.04);
    this.railGeo = new BoxGeometry(0.05, 0.11, 1.12);
    this.connectorGeo = new CylinderGeometry(0.085, 0.11, 0.18, 12);
    this.pulseGeo = new SphereGeometry(0.038, 10, 10);
    this.pulseMat = new MeshBasicMaterial({
      color: "#9ff3ff",
      transparent: true,
      opacity: 0.96,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    this.sharedMats.push(this.pulseMat);

    this.sharedGeos.push(
      this.postGeo,
      this.beamGeo,
      this.shelfGeo,
      this.capGeo,
      this.bladeBoxGeo,
      this.bladeFrontGeo,
      this.bladeLabelGeo,
      this.bladeEdgeGeo,
      this.portGeo,
      this.ledGeo,
      this.sideGlowGeo,
      this.railGeo,
      this.connectorGeo,
      this.pulseGeo,
    );
  }

  private initLighting() {
    const ambient = new AmbientLight("#8eb8e8", 1.38);
    this.scene.add(ambient);

    const key = new DirectionalLight("#dceeff", 2.55);
    key.position.set(5.0, 9.8, 8.5);
    this.scene.add(key);

    const rim = new DirectionalLight("#56b8ff", 1.85);
    rim.position.set(-7.5, 5.5, -3.5);
    this.scene.add(rim);

    const fill = new DirectionalLight("#2b568a", 1.1);
    fill.position.set(0, 2.5, 8.5);
    this.scene.add(fill);

    this.nexusLight = new PointLight("#5ce1ff", 6.2, 16, 1.35);
    this.nexusLight.position.copy(NEXUS_CENTER);
    this.scene.add(this.nexusLight);
  }

  private initFloor() {
    const floorGeo = new PlaneGeometry(36, 36);
    const floorMat = new MeshBasicMaterial({
      map: this.sharedTextures[0],
      transparent: true,
      opacity: 0.95,
      depthWrite: false,
      side: DoubleSide,
    });
    const floor = new Mesh(floorGeo, floorMat);
    floor.rotation.x = -Math.PI / 2;
    floor.position.y = -0.02;
    this.scene.add(floor);
    this.sharedGeos.push(floorGeo);
    this.sharedMats.push(floorMat);

    // 核心底座微光圆环
    const ringGeo = new TorusGeometry(0.96, 0.014, 8, 64);
    const ringMat = new MeshBasicMaterial({
      color: "#4db8ff",
      transparent: true,
      opacity: 0.28,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    const ring = new Mesh(ringGeo, ringMat);
    ring.rotation.x = Math.PI / 2;
    ring.position.set(NEXUS_CENTER.x, 0.02, NEXUS_CENTER.z);
    this.scene.add(ring);
    this.sharedGeos.push(ringGeo);
    this.sharedMats.push(ringMat);
  }

  private initNexus() {
    this.nexusGroup.position.copy(NEXUS_CENTER);

    const coreGeo = new SphereGeometry(0.38, 28, 28);
    this.nexusCoreMat = new MeshBasicMaterial({
      color: "#b9f4ff",
      transparent: true,
      opacity: 0.9,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    this.nexusCoreMesh = new Mesh(coreGeo, this.nexusCoreMat);
    this.nexusGroup.add(this.nexusCoreMesh);

    const hitGeo = new SphereGeometry(0.95, 16, 16);
    const hitMat = new MeshBasicMaterial({
      transparent: true,
      opacity: 0,
      depthWrite: false,
    });
    this.nexusHitMesh = new Mesh(hitGeo, hitMat);
    this.nexusHitMesh.userData = { isNexus: true };
    this.nexusGroup.add(this.nexusHitMesh);

    const icoGeo = new IcosahedronGeometry(0.68, 1);
    const edgesGeo = new EdgesGeometry(icoGeo);
    this.nexusWireMat = new LineBasicMaterial({
      color: "#7ae6ff",
      transparent: true,
      opacity: 0.85,
      blending: AdditiveBlending,
    });
    this.nexusWireMesh = new LineSegments(edgesGeo, this.nexusWireMat);
    this.nexusGroup.add(this.nexusWireMesh);

    const outerGeo = new IcosahedronGeometry(0.78, 1);
    this.nexusOuterWireMat = new MeshBasicMaterial({
      color: "#53b8ff",
      wireframe: true,
      transparent: true,
      opacity: 0.34,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    this.nexusOuterWire = new Mesh(outerGeo, this.nexusOuterWireMat);
    this.nexusGroup.add(this.nexusOuterWire);

    const ringGeo1 = new TorusGeometry(0.92, 0.011, 8, 64);
    this.nexusRingMat = new MeshBasicMaterial({
      color: "#6ad8ff",
      transparent: true,
      opacity: 0.55,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    this.nexusRing1 = new Mesh(ringGeo1, this.nexusRingMat);
    this.nexusRing1.rotation.set(Math.PI * 0.38, 0.25, 0);
    this.nexusGroup.add(this.nexusRing1);

    const ringGeo2 = new TorusGeometry(1.04, 0.008, 8, 64);
    this.nexusRing2 = new Mesh(ringGeo2, this.nexusRingMat);
    this.nexusRing2.rotation.set(-Math.PI * 0.32, -0.45, 0.3);
    this.nexusGroup.add(this.nexusRing2);

    this.nexusGlowMat = new SpriteMaterial({
      map: this.sharedTextures[3],
      color: "#5ce1ff",
      transparent: true,
      opacity: 0.72,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    this.nexusGlowSprite = new Sprite(this.nexusGlowMat);
    this.nexusGlowSprite.scale.set(2.8, 2.8, 1);
    this.nexusGroup.add(this.nexusGlowSprite);

    this.nexusFlareMat = new SpriteMaterial({
      map: this.sharedTextures[4],
      color: "#c8f8ff",
      transparent: true,
      opacity: 0.72,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    this.nexusFlareSprite = new Sprite(this.nexusFlareMat);
    this.nexusFlareSprite.scale.set(1.2, 1.2, 1);
    this.nexusGroup.add(this.nexusFlareSprite);

    this.scene.add(this.nexusGroup);
    this.sharedGeos.push(coreGeo, hitGeo, icoGeo, edgesGeo, outerGeo, ringGeo1, ringGeo2);
    this.sharedMats.push(
      this.nexusCoreMat,
      hitMat,
      this.nexusWireMat,
      this.nexusOuterWireMat,
      this.nexusRingMat,
      this.nexusGlowMat,
      this.nexusFlareMat,
    );
  }

  private initPulsePool() {
    this.pulseMesh = new InstancedMesh(this.pulseGeo, this.pulseMat, MAX_PULSES);
    this.pulseMesh.count = 0;
    this.pulseMesh.frustumCulled = false;
    this.scene.add(this.pulseMesh);
  }

  public updateSnapshot(next: SceneSnapshot) {
    const focusChanged = next.focusedGroupKey !== this.lastFocusedKey;
    this.lastFocusedKey = next.focusedGroupKey;
    this.snapshot = next;
    this.mode = next.mode;

    const effectiveGroups = next.mode === "locked" ? [] : next.groups;
    const sig = effectiveGroups
      .map((g) => `${g.key}:${g.name}:${g.servers.map((s) => `${s.id}~${s.name}~${s.host}:${s.port}`).join(",")}`)
      .join("|");

    if (sig !== this.rackSignature) {
      this.rackSignature = sig;
      this.rebuildRacks(effectiveGroups);
    }

    if (focusChanged) {
      // 每次切换聚焦机架或返回全景时归零手动偏航/缩放，确保正对精准落位
      this.targetOrbitYaw = 0;
      this.targetOrbitPitch = 0;
      this.targetOrbitZoom = 1;
    }

    this.syncBladeStates();
    this.syncPelicanTargets();
    this.updateCameraGoal();
    this.dirtyProjection = true;
    this.renderOnce();
  }

  public resetCamera() {
    this.targetOrbitYaw = 0;
    this.targetOrbitPitch = 0;
    this.targetOrbitZoom = 1;
    this.dirtyProjection = true;
    this.renderOnce();
  }

  public wakePelican() {
    this.patrolPelican.wakeUp();
    this.dirtyProjection = true;
    this.renderOnce();
  }

  private planRackSlots(groups: GridGroup[]): RackSlotPlan[] {
    if (!groups.length) return [];
    const plans: RackSlotPlan[] = [];
    for (const g of groups) {
      if (g.servers.length <= MAX_BLADES_PER_RACK) {
        plans.push({
          key: g.key,
          label: g.name,
          count: g.servers.length,
          pos: new Vector3(),
          yaw: 0,
          servers: g.servers,
          isEmpty: g.servers.length === 0,
        });
      } else {
        for (let i = 0; i < g.servers.length; i += MAX_BLADES_PER_RACK) {
          const chunk = g.servers.slice(i, i + MAX_BLADES_PER_RACK);
          const part = Math.floor(i / MAX_BLADES_PER_RACK) + 1;
          plans.push({
            key: `${g.key}#${part}`,
            label: `${g.name} #${part}`,
            count: chunk.length,
            pos: new Vector3(),
            yaw: 0,
            servers: chunk,
            isEmpty: false,
          });
        }
      }
    }

    // 整齐紧凑的向心圆弧并排阵列：统一弧长步距 ARC_STEP=2.58（柜宽 2.22 + 缝隙 0.36），左右严格对称
    const total = plans.length;
    if (total === 1) {
      plans[0].pos.set(0, 0, -1.65);
      plans[0].yaw = 0;
      this.arcSpanWidth = 3.2;
      this.arcCenterDepth = -1.65;
    } else {
      const radius = Math.max(
        5.0,
        Math.min(9.2, total <= 3 ? 5.35 : total <= 5 ? 6.1 : (total * ARC_STEP) / (Math.PI * 0.62)),
      );
      const stepAngle = Math.min(0.49, ARC_STEP / radius);
      let minX = Infinity;
      let maxX = -Infinity;
      let sumZ = 0;
      plans.forEach((p, idx) => {
        const theta = (idx - (total - 1) / 2) * stepAngle;
        const x = Math.sin(theta) * radius;
        const z = ARC_CENTER_Z - Math.cos(theta) * radius;
        p.pos.set(x, 0, z);
        p.yaw = -theta; // 正面严格向心指向前景 AI 核心与用户视角
        minX = Math.min(minX, x - 1.15);
        maxX = Math.max(maxX, x + 1.15);
        sumZ += z;
      });
      this.arcSpanWidth = Math.max(4.6, maxX - minX);
      this.arcCenterDepth = sumZ / total;
    }
    return plans;
  }

  private clearDynamicObjects() {
    this.rackRoot.clear();
    this.fiberRoot.clear();
    for (const g of this.dynamicGeos) g.dispose();
    for (const m of this.dynamicMats) m.dispose();
    for (const t of this.dynamicTextures) t.dispose();
    this.dynamicGeos = [];
    this.dynamicMats = [];
    this.dynamicTextures = [];
    this.racks = [];
    this.hoveredSwitchBladeId = null;
  }

  private rebuildRacks(groups: GridGroup[]) {
    this.clearDynamicObjects();
    const plans = this.planRackSlots(groups);

    for (const plan of plans) {
      const rackGroup = new Group();
      rackGroup.position.copy(plan.pos);
      rackGroup.rotation.y = plan.yaw;

      const slotCount = Math.max(3, plan.servers.length);
      const slotPitch = 0.58;
      const baseH = 0.16;
      const rackH = baseH + slotCount * slotPitch + 0.34;

      // 4 根立柱
      const postPositions: [number, number][] = [
        [-1.02, 0.58],
        [1.02, 0.58],
        [-1.02, -0.58],
        [1.02, -0.58],
      ];
      for (const [px, pz] of postPositions) {
        const post = new Mesh(this.postGeo, this.rackMetalMat);
        post.scale.set(1, rackH, 1);
        post.position.set(px, rackH / 2, pz);
        post.userData = { rackKey: plan.key };
        rackGroup.add(post);
      }

      // 底座 & 顶盖
      const base = new Mesh(this.capGeo, this.rackDarkMat);
      base.position.set(0, 0.07, 0);
      base.userData = { rackKey: plan.key };
      rackGroup.add(base);

      const top = new Mesh(this.capGeo, this.rackMetalMat);
      top.position.set(0, rackH + 0.04, 0);
      top.userData = { rackKey: plan.key };
      rackGroup.add(top);

      // 顶部边缘青蓝微光线框
      const topBeam = new Mesh(this.beamGeo, this.rackMetalMat);
      topBeam.position.set(0, rackH - 0.06, 0.58);
      topBeam.userData = { rackKey: plan.key };
      rackGroup.add(topBeam);

      // 机柜外框极细冰蓝轮廓线（增强立体剪影，聚焦时提亮）
      const frameEdgeGeo = new EdgesGeometry(new BoxGeometry(2.14, rackH, 1.24));
      const frameEdgeMat = new LineBasicMaterial({
        color: "#6bbcff",
        transparent: true,
        opacity: 0.24,
      });
      const frameEdges = new LineSegments(frameEdgeGeo, frameEdgeMat);
      frameEdges.position.set(0, rackH / 2, 0);
      rackGroup.add(frameEdges);
      this.dynamicGeos.push(frameEdgeGeo);
      this.dynamicMats.push(frameEdgeMat);

      // 背板
      const backGeo = new PlaneGeometry(1.96, rackH - 0.2);
      const backMesh = new Mesh(backGeo, this.rackDarkMat);
      backMesh.position.set(0, rackH / 2, -0.61);
      backMesh.userData = { rackKey: plan.key };
      rackGroup.add(backMesh);
      this.dynamicGeos.push(backGeo);

      // 内部隔层导轨
      for (let i = 0; i <= slotCount; i++) {
        const shelf = new Mesh(this.shelfGeo, this.rackDarkMat);
        shelf.position.set(0, baseH + i * slotPitch, 0);
        shelf.userData = { rackKey: plan.key };
        rackGroup.add(shelf);
      }

      const labelAnchor = new Object3D();
      labelAnchor.position.set(0, rackH + 0.54, 0);
      rackGroup.add(labelAnchor);

      this.rackRoot.add(rackGroup);
      rackGroup.updateMatrixWorld(true);

      const blades: BladeRuntime[] = [];
      for (let idx = 0; idx < plan.servers.length; idx++) {
        const server = plan.servers[idx];
        // 从上往下排列，视觉更符合真实机柜与参考图
        const slotY = baseH + (slotCount - 1 - idx) * slotPitch + slotPitch * 0.5;
        const drawer = new Group();
        drawer.position.set(0, slotY, 0.02);

        const body = new Mesh(this.bladeBoxGeo, this.bladeBodyMat);
        body.userData = { serverId: server.id, rackKey: plan.key };
        drawer.add(body);

        const front = new Mesh(this.bladeFrontGeo, this.bladeFrontMat);
        front.position.set(0, 0, 0.565);
        front.userData = { serverId: server.id, rackKey: plan.key };
        drawer.add(front);

        // 刀片机身原生高清标签贴图（名称 + IP:Port + 物理拨动开关）
        const labelCanvas = document.createElement("canvas");
        labelCanvas.width = 768;
        labelCanvas.height = 164;
        const labelTex = new CanvasTexture(labelCanvas);
        labelTex.colorSpace = SRGBColorSpace;
        labelTex.anisotropy = this.maxAnisotropy;
        const labelMat = new MeshStandardMaterial({
          map: labelTex,
          emissiveMap: labelTex,
          emissive: "#ffffff",
          emissiveIntensity: 0.78,
          roughness: 0.34,
          metalness: 0.1,
        });
        const frontLabelMesh = new Mesh(this.bladeLabelGeo, labelMat);
        frontLabelMesh.position.set(0, 0, 0.594);
        frontLabelMesh.userData = { serverId: server.id, rackKey: plan.key, isFrontLabel: true };
        drawer.add(frontLabelMesh);
        this.dynamicTextures.push(labelTex);
        this.dynamicMats.push(labelMat);

        // 双侧滑轨（抽出时清晰可见）
        const leftRail = new Mesh(this.railGeo, this.railMat);
        leftRail.position.set(-0.96, -0.1, 0);
        drawer.add(leftRail);
        const rightRail = new Mesh(this.railGeo, this.railMat);
        rightRail.position.set(0.96, -0.1, 0);
        drawer.add(rightRail);

        // 侧边青蓝发光导光条（抽出时展现科技层次感）
        const sideGlowMat = new MeshBasicMaterial({
          color: "#5ce1ff",
          transparent: true,
          opacity: 0.14,
          blending: AdditiveBlending,
        });
        const leftGlow = new Mesh(this.sideGlowGeo, sideGlowMat);
        leftGlow.position.set(-0.955, 0.04, 0);
        drawer.add(leftGlow);
        const rightGlow = new Mesh(this.sideGlowGeo, sideGlowMat);
        rightGlow.position.set(0.955, 0.04, 0);
        drawer.add(rightGlow);

        // 刀片轮廓发光线框
        const edgeMat = new LineBasicMaterial({
          color: "#5ce1ff",
          transparent: true,
          opacity: 0.22,
        });
        const edges = new LineSegments(this.bladeEdgeGeo, edgeMat);
        drawer.add(edges);

        // 刀片机身左侧 LED 已合入原生标签贴图，此处保留隐形占位材质以复用状态逻辑
        const ledMat = new MeshBasicMaterial({ color: "#3f5069", visible: false });
        const led = new Mesh(this.ledGeo, ledMat);
        led.position.set(-0.84, 0, 0.595);
        drawer.add(led);

        const railGlowMat = new MeshBasicMaterial({
          color: "#5ce1ff",
          transparent: true,
          opacity: 0.18,
          blending: AdditiveBlending,
        });
        const portMesh = new Mesh(this.portGeo, railGlowMat);
        const fiberSide = plan.pos.x <= NEXUS_CENTER.x ? 1 : -1;
        portMesh.position.set(fiberSide * 0.99, 0, 0.02);
        drawer.add(portMesh);

        const frontAnchor = new Object3D();
        frontAnchor.position.set(0, 0, 0.596);
        drawer.add(frontAnchor);

        rackGroup.add(drawer);
        this.dynamicMats.push(sideGlowMat, edgeMat, ledMat, railGlowMat);

        blades.push({
          serverId: server.id,
          serverName: server.name,
          serverHost: server.host,
          serverPort: server.port,
          rackKey: plan.key,
          drawer,
          baseZ: 0.02,
          pullOffset: 0,
          frontAnchor,
          frontLabelMesh,
          labelCanvas,
          labelTex,
          labelMat,
          labelSig: "",
          fiberStartLocal: new Vector3(fiberSide * 1.02, 0, 0.02),
          fiberStartWorld: new Vector3(),
          portMesh,
          ledMat,
          edgeMat,
          sideGlowMat,
          railGlowMat,
          chassisMat: this.bladeBodyMat,
          fiberCurve: null,
          fiberSolid: null,
          fiberGlow: null,
          fiberSolidMat: null,
          fiberGlowMat: null,
          fiberDashed: null,
          fiberDashedMat: null,
          portWorldPos: new Vector3(),
          nexusPortPos: new Vector3(),
          connectorMesh: null,
          connectorMat: null,
          connState: "disconnected",
          highLoad: false,
          selected: false,
          highlighted: false,
          pulsing: false,
          pulseTone: "mcp",
          baseYaw: plan.yaw,
        });
      }

      this.racks.push({
        key: plan.key,
        group: rackGroup,
        labelAnchor,
        targetPos: plan.pos.clone(),
        homePos: plan.pos.clone(),
        homeYaw: plan.yaw,
        worldCenter: new Vector3(plan.pos.x, rackH * 0.5, plan.pos.z),
        rackHeight: rackH,
        frameEdgeMat,
        yaw: plan.yaw,
        isEmpty: plan.isEmpty,
        slots: slotCount,
        blades,
      });
    }

    // 为每台刀片构建从机柜脚下扇形汇聚至前景 AI 核心中枢的 3D 光纤
    this.rackRoot.updateMatrixWorld(true);
    let globalIdx = 0;
    const totalBlades = this.racks.reduce((sum, r) => sum + r.blades.length, 0);
    for (const rack of this.racks) {
      const count = rack.blades.length;
      for (let localIdx = 0; localIdx < count; localIdx++) {
        this.buildFiberForBlade(rack.blades[localIdx], rack, localIdx, count, globalIdx, Math.max(1, totalBlades));
        globalIdx++;
      }
    }
  }

  private buildFiberForBlade(
    blade: BladeRuntime,
    rack: RackRuntime,
    localIdx: number,
    rackBladeCount: number,
    globalIdx: number,
    total: number,
  ) {
    // 机柜局部前缘光缆槽起跳点：按刀片在柜内序号水平分散 [-0.58, +0.58]，不碰邻柜也不遮挡刀片贴纸
    const laneX = rackBladeCount <= 1 ? 0 : MathUtils.lerp(-0.58, 0.58, localIdx / (rackBladeCount - 1));
    const localStart = new Vector3(laneX, 0.14, 0.68);
    const p0 = rack.group.localToWorld(localStart.clone());
    blade.portWorldPos.copy(p0);

    const dir = p0.clone().sub(NEXUS_CENTER).normalize();
    const spreadY = total <= 1 ? 0 : MathUtils.lerp(-0.18, 0.18, (globalIdx % 5) / 4);
    const nexusPort = NEXUS_CENTER.clone().add(dir.clone().multiplyScalar(0.78));
    nexusPort.y = Math.max(0.45, nexusPort.y + spreadY * 0.45);
    blade.nexusPortPos.copy(nexusPort);

    // AI 核心侧的金属光纤接插件圆环
    const connectorMat = new MeshStandardMaterial({
      color: "#6b86a8",
      metalness: 0.88,
      roughness: 0.25,
      emissive: "#0c2238",
      emissiveIntensity: 0.5,
    });
    const connector = new Mesh(this.connectorGeo, connectorMat);
    connector.position.copy(nexusPort);
    connector.scale.set(0.84, 0.84, 0.84);
    const up = new Vector3(0, 1, 0);
    connector.quaternion.setFromUnitVectors(up, dir.clone().normalize());
    this.fiberRoot.add(connector);
    blade.connectorMesh = connector;
    blade.connectorMat = connectorMat;
    this.dynamicMats.push(connectorMat);

    // 低弧扇形贴地滑向前景能量球，整齐收敛
    const mid1 = p0.clone().lerp(nexusPort, 0.34);
    mid1.y = 0.08 + (localIdx % 3) * 0.04;
    const mid2 = p0.clone().lerp(nexusPort, 0.72);
    mid2.y = Math.max(0.24, nexusPort.y * 0.48 + (localIdx % 2) * 0.05);
    const curve = new CatmullRomCurve3([p0, mid1, mid2, nexusPort]);
    blade.fiberCurve = curve;

    // 实线发光光纤（已连接 / 异常 / 脉冲）
    const tubeGeo = new TubeGeometry(curve, 24, 0.011, 5, false);
    const fiberSolidMat = new MeshBasicMaterial({
      color: "#7eeaff",
      transparent: true,
      opacity: 0.92,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    const fiberSolid = new Mesh(tubeGeo, fiberSolidMat);
    this.fiberRoot.add(fiberSolid);

    // 外层微光泛光套管
    const glowGeo = new TubeGeometry(curve, 20, 0.031, 5, false);
    const fiberGlowMat = new MeshBasicMaterial({
      color: "#38bdf8",
      transparent: true,
      opacity: 0.26,
      blending: AdditiveBlending,
      depthWrite: false,
    });
    const fiberGlow = new Mesh(glowGeo, fiberGlowMat);
    this.fiberRoot.add(fiberGlow);

    // 未连接态暗色虚线光纤
    const linePts = curve.getPoints(32);
    const dashGeo = new BufferGeometry().setFromPoints(linePts);
    const dashArr: number[] = [];
    for (const p of linePts) dashArr.push(p.x, p.y, p.z);
    dashGeo.setAttribute("position", new Float32BufferAttribute(dashArr, 3));
    const dashMat = new LineDashedMaterial({
      color: "#4d6787",
      dashSize: 0.14,
      gapSize: 0.12,
      transparent: true,
      opacity: 0.42,
    });
    const dashLine = new Line(dashGeo, dashMat);
    dashLine.computeLineDistances();
    this.fiberRoot.add(dashLine);

    blade.fiberSolid = fiberSolid;
    blade.fiberGlow = fiberGlow;
    blade.fiberSolidMat = fiberSolidMat;
    blade.fiberGlowMat = fiberGlowMat;
    blade.fiberDashed = dashLine;
    blade.fiberDashedMat = dashMat;

    this.dynamicGeos.push(tubeGeo, glowGeo, dashGeo);
    this.dynamicMats.push(fiberSolidMat, fiberGlowMat, dashMat);
  }

  private syncBladeStates() {
    const pulseMap = new Map<string, PulseSignal>();
    for (const p of this.snapshot.pulses) {
      if (p.active) pulseMap.set(p.serverId, p);
    }
    const approvalIds = new Set(this.snapshot.approvalServerIds);

    for (const rack of this.racks) {
      for (const blade of rack.blades) {
        const state = this.snapshot.connMap[blade.serverId] ?? "disconnected";
        const health = this.snapshot.healthMap[blade.serverId];
        const highLoad = state === "connected" && health?.highLoad === true;
        const selected = this.snapshot.selectedId === blade.serverId;
        const highlighted = this.snapshot.highlightedId === blade.serverId || approvalIds.has(blade.serverId);
        const pulse = pulseMap.get(blade.serverId);

        blade.connState = state;
        blade.highLoad = highLoad;
        blade.selected = selected;
        blade.highlighted = highlighted;
        blade.pulsing = Boolean(pulse);
        blade.pulseTone = pulse?.tone ?? (approvalIds.has(blade.serverId) ? "warn" : "mcp");

        const isOnline = state === "connected";
        const isDanger = state === "error" || highLoad;
        const isWarn = blade.pulseTone === "warn" && (blade.pulsing || approvalIds.has(blade.serverId));
        const showSolid = isOnline || isDanger || state === "connecting" || blade.pulsing;

        if (blade.fiberSolid && blade.fiberGlow && blade.fiberDashed) {
          blade.fiberSolid.visible = showSolid;
          blade.fiberGlow.visible = showSolid;
          blade.fiberDashed.visible = !showSolid;
        }
        if (blade.fiberSolidMat && blade.fiberGlowMat) {
          const fiberColor = isDanger
            ? COLOR_RED
            : isWarn
              ? COLOR_AMBER
              : state === "connecting"
                ? COLOR_CONNECTING
                : COLOR_CYAN;
          blade.fiberSolidMat.color.copy(fiberColor);
          blade.fiberGlowMat.color.copy(fiberColor);
          blade.fiberSolidMat.opacity = blade.pulsing || selected || highlighted ? 0.98 : 0.72;
          blade.fiberGlowMat.opacity = blade.pulsing ? 0.42 : selected || highlighted ? 0.34 : 0.2;
        }
        if (blade.fiberDashedMat) {
          blade.fiberDashedMat.color.copy(selected || highlighted ? COLOR_CYAN : COLOR_OFF_LINE);
          blade.fiberDashedMat.opacity = selected || highlighted ? 0.72 : 0.36;
        }
        if (blade.connectorMat) {
          blade.connectorMat.emissive.copy(
            isDanger ? COLOR_RED : isWarn ? COLOR_AMBER : isOnline ? COLOR_CYAN : COLOR_DIM,
          );
          blade.connectorMat.emissiveIntensity = showSolid ? 0.95 : 0.15;
        }

        // 仅在影响贴图内容的状态变化时重绘单张机身标签贴图（零每帧重绘）
        const hoveredSwitch = this.hoveredSwitchBladeId === blade.serverId;
        const nextSig = `${blade.serverName}|${blade.serverHost}:${blade.serverPort}|${state}|${highLoad ? 1 : 0}|${selected ? 1 : 0}|${highlighted ? 1 : 0}|${blade.pulsing ? 1 : 0}|${hoveredSwitch ? 1 : 0}`;
        if (nextSig !== blade.labelSig) {
          blade.labelSig = nextSig;
          drawBladeSticker(blade.labelCanvas, {
            name: blade.serverName,
            addr: `${blade.serverHost}:${blade.serverPort}`,
            state,
            highLoad,
            selected,
            highlighted,
            pulsing: blade.pulsing,
            hoveredSwitch,
          });
          blade.labelTex.needsUpdate = true;
        }
      }
    }
  }

  private nexusCoreOpacity = 1;
  private focusFadeActive = false;

  private updateCameraGoal() {
    if (this.mode === "locked") {
      this.desiredCameraPos.set(0, 1.85, 7.6);
      this.desiredCameraTarget.set(0, 1.02, 2.35);
      return;
    }

    // 交互态：聚焦机架被端正移至舞台正中前方 (0, 0, 1.35) 且完全面向 +Z，镜头端正对准并自动避让右侧详情卡
    const focused = this.snapshot.focusedGroupKey
      ? this.racks.find((r) => r.key === this.snapshot.focusedGroupKey)
      : null;
    if (this.mode === "interactive" && focused) {
      const visibleHeight = focused.rackHeight + 0.95;
      const dist = Math.max(4.6, (visibleHeight * 0.5) / Math.tan(MathUtils.degToRad(19.5)) / 0.7);
      const rightBias = this.snapshot.inspectorOpen && this.width >= 820 ? dist * 0.17 : 0;

      this.desiredCameraTarget.set(rightBias, focused.rackHeight * 0.5 + 0.12, 1.35);
      this.desiredCameraPos.set(rightBias - 0.12, focused.rackHeight * 0.5 + 0.36, 1.35 + dist);
      return;
    }

    // 自适应全景距离：根据弧形机柜总跨度与视口宽高比确保整排机架落在左右悬浮 HUD 之间
    const aspect = this.width / Math.max(1, this.height);
    const halfFovX = Math.atan(Math.tan(MathUtils.degToRad(19.5)) * aspect);
    const usableRatio = this.snapshot.inspectorOpen && this.width >= 960 ? 0.50 : 0.72;
    const distByWidth = (Math.max(4.6, this.arcSpanWidth) * 0.5) / Math.tan(halfFovX) / usableRatio;
    const dist = MathUtils.clamp(distByWidth, 9.0, 18.0);
    const targetZ = this.arcCenterDepth + 0.95;
    const rightBias = this.snapshot.inspectorOpen && this.width >= 960 ? dist * 0.105 : -dist * 0.03;

    if (this.mode === "ambient") {
      this.desiredCameraTarget.set(0, 1.25, targetZ);
      this.desiredCameraPos.set(0, 4.95 + (dist - 9.0) * 0.24, targetZ + dist + 2.4);
      return;
    }

    this.desiredCameraTarget.set(rightBias, 1.25, targetZ);
    this.desiredCameraPos.set(rightBias, 3.85 + (dist - 9.0) * 0.22, targetZ + dist);
  }

  private startLoop() {
    if (this.loopRunning || this.disposed || this.reducedMotion || this.contextLost) return;
    this.loopRunning = true;
    this.lastFrameTimeMs = performance.now();
    this.lastRenderMs = 0;
    this.renderer.setAnimationLoop(this.animate);
  }

  private stopLoop() {
    if (!this.loopRunning) return;
    this.loopRunning = false;
    this.renderer.setAnimationLoop(null);
  }

  private handleContextLost = (e: Event) => {
    e.preventDefault();
    this.contextLost = true;
    this.stopLoop();
    this.onContextLost?.();
  };

  private handleContextRestored = () => {
    this.contextLost = false;
    this.dirtyProjection = true;
    this.renderOnce();
    this.startLoop();
    this.onContextRestored?.();
  };

  private handleVisibilityChange = () => {
    if (document.hidden) {
      this.stopLoop();
    } else if (!this.disposed) {
      this.lastFrameTimeMs = performance.now();
      if (this.reducedMotion) this.renderOnce();
      else this.startLoop();
    }
  };

  private handleReducedMotionChange = (e: MediaQueryListEvent) => {
    this.reducedMotion = e.matches;
    if (this.reducedMotion) {
      this.pointerParallaxX = 0;
      this.pointerParallaxY = 0;
      this.stopLoop();
    } else {
      this.startLoop();
    }
    this.dirtyProjection = true;
    this.renderOnce();
  };

  private handlePointerDown = (e: PointerEvent) => {
    if (this.mode !== "interactive" || e.button !== 0) return;
    this.dragState = {
      active: true,
      pointerId: e.pointerId,
      lastX: e.clientX,
      lastY: e.clientY,
      moved: false,
    };
  };

  private isSwitchUv(uv: Vector2 | undefined): boolean {
    if (!uv) return false;
    return uv.x >= 0.76 && uv.x <= 0.97 && uv.y >= 0.18 && uv.y <= 0.82;
  }

  private lastHoverAt = 0;

  private updateHover(clientX: number, clientY: number) {
    const now = performance.now();
    if (now - this.lastHoverAt < 40) return;
    this.lastHoverAt = now;
    const rect = this.canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    this.pointerNdc.x = ((clientX - rect.left) / rect.width) * 2 - 1;
    this.pointerNdc.y = -((clientY - rect.top) / rect.height) * 2 + 1;
    this.raycaster.setFromCamera(this.pointerNdc, this.camera);
    if (
      this.mode === "interactive"
      && this.patrolPelican.root.visible
      && this.raycaster.intersectObject(this.patrolPelican.hitMesh, false).length > 0
    ) {
      this.canvas.style.cursor = "pointer";
      if (this.hoveredSwitchBladeId !== null) {
        this.hoveredSwitchBladeId = null;
        this.syncBladeStates();
      }
      return;
    }
    if (!this.focusFadeActive && this.nexusGroup.visible && this.raycaster.intersectObject(this.nexusHitMesh, false).length > 0) {
      this.canvas.style.cursor = "pointer";
      if (this.hoveredSwitchBladeId !== null) {
        this.hoveredSwitchBladeId = null;
        this.syncBladeStates();
      }
      return;
    }
    const visibleGroups = this.racks.filter((r) => r.group.visible).map((r) => r.group);
    const hits = this.raycaster.intersectObjects(visibleGroups, true);
    let nextSwitchId: string | null = null;
    let interactive = false;
    for (const hit of hits) {
      const ud = hit.object.userData;
      if (ud?.isFrontLabel && this.isSwitchUv(hit.uv)) {
        nextSwitchId = ud.serverId as string;
        interactive = true;
        break;
      }
      if (ud?.serverId || ud?.rackKey) {
        interactive = true;
        break;
      }
    }
    this.canvas.style.cursor = interactive ? "pointer" : "grab";
    if (nextSwitchId !== this.hoveredSwitchBladeId) {
      this.hoveredSwitchBladeId = nextSwitchId;
      this.syncBladeStates();
    }
  }

  private handlePointerMove = (e: PointerEvent) => {
    const rect = this.canvas.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0 && !this.reducedMotion && this.mode === "interactive") {
      this.pointerParallaxX = ((e.clientX - rect.left) / rect.width - 0.5) * 0.42;
      this.pointerParallaxY = ((e.clientY - rect.top) / rect.height - 0.5) * 0.2;
    }
    if (!this.dragState.active || this.dragState.pointerId !== e.pointerId) {
      if (this.mode === "interactive" && !this.dragState.active) {
        this.updateHover(e.clientX, e.clientY);
      }
      return;
    }
    const dx = e.clientX - this.dragState.lastX;
    const dy = e.clientY - this.dragState.lastY;
    if (Math.abs(dx) + Math.abs(dy) > 2) this.dragState.moved = true;
    this.dragState.lastX = e.clientX;
    this.dragState.lastY = e.clientY;
    const yawLimit = this.snapshot.focusedGroupKey ? 0.48 : 0.82;
    this.targetOrbitYaw = MathUtils.clamp(this.targetOrbitYaw - dx * 0.0055, -yawLimit, yawLimit);
    this.targetOrbitPitch = MathUtils.clamp(this.targetOrbitPitch + dy * 0.0038, -0.26, 0.36);
    this.dirtyProjection = true;
    if (this.reducedMotion) this.renderOnce();
  };

  private handlePointerUp = (e: PointerEvent) => {
    if (!this.dragState.active || this.dragState.pointerId !== e.pointerId) return;
    const moved = this.dragState.moved;
    this.dragState.active = false;
    if (!moved && this.mode === "interactive") {
      this.pickAt(e.clientX, e.clientY);
    }
  };

  private handleWheel = (e: WheelEvent) => {
    if (this.mode !== "interactive") return;
    e.preventDefault();
    this.targetOrbitZoom = MathUtils.clamp(this.targetOrbitZoom + e.deltaY * 0.0008, 0.72, 1.48);
    this.dirtyProjection = true;
    if (this.reducedMotion) this.renderOnce();
  };

  private pickAt(clientX: number, clientY: number) {
    const rect = this.canvas.getBoundingClientRect();
    this.pointerNdc.x = ((clientX - rect.left) / rect.width) * 2 - 1;
    this.pointerNdc.y = -((clientY - rect.top) / rect.height) * 2 + 1;
    this.raycaster.setFromCamera(this.pointerNdc, this.camera);
    if (
      this.mode === "interactive"
      && this.patrolPelican.root.visible
      && this.raycaster.intersectObject(this.patrolPelican.hitMesh, false).length > 0
    ) {
      if (this.patrolPelican.isSlacking()) {
        this.patrolPelican.wakeUp();
        this.dirtyProjection = true;
        return;
      }
      if (this.patrolPelican.state.serverId && this.patrolPelican.state.rackKey) {
        this.onClickPelican?.(this.patrolPelican.state.serverId, this.patrolPelican.state.rackKey);
        return;
      }
    }
    if (!this.focusFadeActive && this.nexusGroup.visible && this.raycaster.intersectObject(this.nexusHitMesh, false).length > 0) {
      this.onClickNexus?.();
      return;
    }
    const visibleGroups = this.racks.filter((r) => r.group.visible).map((r) => r.group);
    const hits = this.raycaster.intersectObjects(visibleGroups, true);
    for (const hit of hits) {
      const ud = hit.object.userData;
      if (ud?.isFrontLabel && this.isSwitchUv(hit.uv)) {
        this.onToggleBlade(ud.serverId as string);
        return;
      }
      if (ud?.serverId) {
        this.onSelectBlade(ud.serverId as string, ud.rackKey as string);
        return;
      }
      if (ud?.rackKey) {
        this.onFocusRack(ud.rackKey as string);
        return;
      }
    }
    this.onClearFocus();
  }

  private renderOnce() {
    if (this.disposed || this.contextLost) return;
    this.stepSimulation(0, true);
    this.renderer.render(this.scene, this.camera);
    this.emitProjection(true);
    this.dirtyProjection = false;
  }

  private animate = () => {
    if (this.disposed || this.contextLost) return;
    const now = performance.now();
    const minInterval = this.mode === "interactive"
      ? (this.perfTier === "lite" ? 40 : 15.5)
      : 66;
    if (this.lastRenderMs > 0 && now - this.lastRenderMs < minInterval && !this.dirtyProjection) {
      return;
    }
    const dt = this.lastFrameTimeMs > 0
      ? Math.min(0.05, Math.max(0, (now - this.lastFrameTimeMs) / 1000))
      : 0.016;
    this.lastFrameTimeMs = now;
    this.lastRenderMs = now;
    if (!this.reducedMotion) {
      this.elapsed += dt;
    }
    const { staticMoved } = this.stepSimulation(dt, false);
    this.renderer.render(this.scene, this.camera);

    const staticChanged = this.dirtyProjection || staticMoved;
    const pelicanVisible = this.mode === "interactive" && this.patrolPelican.state.visible;
    if (staticChanged || pelicanVisible !== this.lastPelicanVisible) {
      this.lastPelicanVisible = pelicanVisible;
      this.emitProjection(staticChanged);
      this.dirtyProjection = false;
    }
  };

  private stepSimulation(dt: number, snap: boolean): { staticMoved: boolean; pelicanMoved: boolean } {
    let staticMoved = false;
    const lerpAmt = snap || this.reducedMotion ? 1 : 1 - Math.exp(-dt * 5.2);

    const prevYaw = this.orbitYaw;
    const prevPitch = this.orbitPitch;
    const prevZoom = this.orbitZoom;
    const prevPx = this.currentParallaxX;
    const prevPy = this.currentParallaxY;
    this.orbitYaw = MathUtils.lerp(this.orbitYaw, this.targetOrbitYaw, lerpAmt);
    this.orbitPitch = MathUtils.lerp(this.orbitPitch, this.targetOrbitPitch, lerpAmt);
    this.orbitZoom = MathUtils.lerp(this.orbitZoom, this.targetOrbitZoom, lerpAmt);
    this.currentParallaxX = MathUtils.lerp(this.currentParallaxX, this.pointerParallaxX, lerpAmt * 0.7);
    this.currentParallaxY = MathUtils.lerp(this.currentParallaxY, this.pointerParallaxY, lerpAmt * 0.7);
    if (
      Math.abs(this.orbitYaw - prevYaw) > 0.0002
      || Math.abs(this.orbitPitch - prevPitch) > 0.0002
      || Math.abs(this.orbitZoom - prevZoom) > 0.0002
      || Math.abs(this.currentParallaxX - prevPx) > 0.0005
      || Math.abs(this.currentParallaxY - prevPy) > 0.0005
    ) {
      staticMoved = true;
    }

    // 计算围绕目标点的轨道镜头坐标（零堆分配）
    this.tmpRel.subVectors(this.desiredCameraPos, this.desiredCameraTarget).multiplyScalar(this.orbitZoom);
    const cosY = Math.cos(this.orbitYaw);
    const sinY = Math.sin(this.orbitYaw);
    const rotX = this.tmpRel.x * cosY + this.tmpRel.z * sinY;
    const rotZ = -this.tmpRel.x * sinY + this.tmpRel.z * cosY;
    this.tmpRel.x = rotX + this.currentParallaxX;
    this.tmpRel.y = Math.max(1.25, this.tmpRel.y + this.orbitPitch * 5.2 - this.currentParallaxY);
    this.tmpRel.z = rotZ;

    this.tmpTargetPos.addVectors(this.desiredCameraTarget, this.tmpRel);
    const camPosBeforeX = this.camera.position.x;
    const camPosBeforeY = this.camera.position.y;
    const camPosBeforeZ = this.camera.position.z;
    const tgtBeforeX = this.cameraTarget.x;
    const tgtBeforeY = this.cameraTarget.y;
    const tgtBeforeZ = this.cameraTarget.z;
    this.cameraTarget.lerp(this.desiredCameraTarget, lerpAmt);
    this.camera.position.lerp(this.tmpTargetPos, lerpAmt);
    this.camera.lookAt(this.cameraTarget);
    if (
      Math.abs(this.camera.position.x - camPosBeforeX) > 0.0008
      || Math.abs(this.camera.position.y - camPosBeforeY) > 0.0008
      || Math.abs(this.camera.position.z - camPosBeforeZ) > 0.0008
      || Math.abs(this.cameraTarget.x - tgtBeforeX) > 0.0008
      || Math.abs(this.cameraTarget.y - tgtBeforeY) > 0.0008
      || Math.abs(this.cameraTarget.z - tgtBeforeZ) > 0.0008
    ) {
      staticMoved = true;
    }

    // AI 核心中枢始终保持标志性冰蓝高能色；仅待人工审批时切琥珀警戒态（高负载红光限定在告警刀片与其光纤）
    let hasPulse = false;
    for (const r of this.racks) {
      for (const b of r.blades) {
        if (b.pulsing) hasPulse = true;
      }
    }
    const coreColor = this.snapshot.approvalCount > 0 ? COLOR_AMBER : COLOR_CYAN;
    const coreInner = this.snapshot.approvalCount > 0 ? COLOR_AMBER : COLOR_ICE;

    const hasApproval = this.snapshot.approvalCount > 0;
    const breatheFreq = hasPulse ? 5.2 : hasApproval ? 3.8 : 2.1;
    const breathe = this.reducedMotion ? 1 : 0.9 + Math.sin(this.elapsed * breatheFreq) * 0.1;
    const focusKey = this.snapshot.focusedGroupKey;
    const isSoloFocus = this.mode === "interactive" && Boolean(focusKey);

    // 聚焦单机架时彻底隐藏 AI 核心中枢、光纤与脉冲，保证正面零遮挡
    this.focusFadeActive = isSoloFocus;
    const targetCoreAlpha = isSoloFocus ? 0 : 1;
    this.nexusCoreOpacity = MathUtils.lerp(this.nexusCoreOpacity, targetCoreAlpha, lerpAmt);

    this.nexusLight.color.lerp(coreColor, lerpAmt);
    this.nexusLight.intensity = (hasPulse ? 7.8 : 6.0) * breathe * this.nexusCoreOpacity;
    this.nexusCoreMat.color.lerp(coreInner, lerpAmt);
    this.nexusCoreMat.opacity = 0.9 * this.nexusCoreOpacity;
    this.nexusWireMat.color.lerp(coreColor, lerpAmt);
    this.nexusWireMat.opacity = 0.85 * this.nexusCoreOpacity;
    this.nexusOuterWireMat.color.lerp(coreColor, lerpAmt);
    this.nexusOuterWireMat.opacity = 0.34 * this.nexusCoreOpacity;
    this.nexusRingMat.color.lerp(coreColor, lerpAmt);
    this.nexusRingMat.opacity = 0.55 * this.nexusCoreOpacity;
    this.nexusGlowMat.color.lerp(coreColor, lerpAmt);
    this.nexusGlowMat.opacity = (hasPulse ? 0.86 : 0.66) * breathe * this.nexusCoreOpacity;
    this.nexusFlareMat.color.lerp(coreInner, lerpAmt);
    this.nexusFlareMat.opacity = 0.72 * this.nexusCoreOpacity;
    this.nexusGroup.visible = this.nexusCoreOpacity > 0.06;
    const flareScale = (hasPulse ? 1.55 : hasApproval ? 1.42 : 1.24) * breathe;
    this.nexusFlareSprite.scale.set(flareScale, flareScale, 1);

    if (!this.reducedMotion) {
      const spinSpeed = hasPulse ? 1.65 : this.mode === "locked" ? 0.25 : 0.42;
      this.nexusWireMesh.rotation.y += dt * spinSpeed;
      this.nexusWireMesh.rotation.x += dt * spinSpeed * 0.35;
      this.nexusOuterWire.rotation.y -= dt * spinSpeed * 0.55;
      this.nexusRing1.rotation.z += dt * spinSpeed * 0.48;
      this.nexusRing2.rotation.z -= dt * spinSpeed * 0.34;
    }

    // 刀片 Z 轴抽拉动画 + 高负载红光闪动 + 聚焦独显置前插值
    let pulseCount = 0;
    let allRacksHome = true;
    const redFlash = this.reducedMotion ? 0.95 : 0.58 + Math.sin(this.elapsed * 6.4) * 0.42;
    const greenPulse = this.reducedMotion ? 0.9 : 0.78 + Math.sin(this.elapsed * 2.8) * 0.22;

    for (const rack of this.racks) {
      const isFocusedRack = isSoloFocus && rack.key === focusKey;
      rack.group.visible = !isSoloFocus || isFocusedRack;

      const destX = isFocusedRack ? 0 : rack.homePos.x;
      const destY = isFocusedRack ? 0 : rack.homePos.y;
      const destZ = isFocusedRack ? 1.35 : rack.homePos.z;
      const destYaw = isFocusedRack ? 0 : rack.homeYaw;

      const nextX = MathUtils.lerp(rack.group.position.x, destX, lerpAmt);
      const nextY = MathUtils.lerp(rack.group.position.y, destY, lerpAmt);
      const nextZ = MathUtils.lerp(rack.group.position.z, destZ, lerpAmt);
      const nextYaw = MathUtils.lerp(rack.group.rotation.y, destYaw, lerpAmt);

      if (
        Math.abs(nextX - rack.group.position.x) > 0.001 ||
        Math.abs(nextY - rack.group.position.y) > 0.001 ||
        Math.abs(nextZ - rack.group.position.z) > 0.001 ||
        Math.abs(nextYaw - rack.group.rotation.y) > 0.001
      ) {
        rack.group.position.set(nextX, nextY, nextZ);
        rack.group.rotation.y = nextYaw;
        rack.yaw = nextYaw;
        rack.worldCenter.set(nextX, rack.rackHeight * 0.5, nextZ);
        staticMoved = true;
        this.dirtyProjection = true;
      }

      if (rack.group.position.distanceTo(rack.homePos) > 0.16) {
        allRacksHome = false;
      }

      // 聚焦机架外框高亮
      const targetEdgeOpacity = !isSoloFocus ? 0.24 : isFocusedRack ? 0.62 : 0.1;
      rack.frameEdgeMat.opacity = MathUtils.lerp(rack.frameEdgeMat.opacity, targetEdgeOpacity, lerpAmt);

      for (const blade of rack.blades) {
        if (blade.connectorMesh) blade.connectorMesh.visible = !isSoloFocus;
        const targetPull = blade.selected || blade.highlighted ? 0.58 : 0;
        const nextPull = MathUtils.lerp(blade.pullOffset, targetPull, lerpAmt);
        if (Math.abs(nextPull - blade.pullOffset) > 0.001) {
          blade.pullOffset = nextPull;
          blade.drawer.position.z = blade.baseZ + blade.pullOffset;
          staticMoved = true;
          this.dirtyProjection = true;
        }

        const isDanger = blade.connState === "error" || blade.highLoad;
        const isOnline = blade.connState === "connected";

        if (isDanger) {
          blade.ledMat.color.copy(COLOR_RED);
          blade.edgeMat.color.copy(COLOR_RED);
          blade.edgeMat.opacity = 0.55 + redFlash * 0.45;
          blade.sideGlowMat.color.copy(COLOR_RED);
          blade.sideGlowMat.opacity = 0.24 + redFlash * 0.46;
        } else if (blade.selected || blade.highlighted) {
          const focusColor = blade.pulseTone === "warn" ? COLOR_AMBER : COLOR_CYAN;
          blade.ledMat.color.copy(isOnline ? COLOR_GREEN : focusColor);
          blade.edgeMat.color.copy(focusColor);
          blade.edgeMat.opacity = 0.88;
          blade.sideGlowMat.color.copy(focusColor);
          blade.sideGlowMat.opacity = 0.54;
        } else if (isOnline) {
          blade.ledMat.color.copy(COLOR_GREEN);
          blade.edgeMat.color.copy(COLOR_CYAN);
          blade.edgeMat.opacity = 0.26 + greenPulse * 0.14;
          blade.sideGlowMat.color.copy(COLOR_CYAN);
          blade.sideGlowMat.opacity = 0.16;
        } else if (blade.connState === "connecting") {
          blade.ledMat.color.copy(COLOR_CONNECTING);
          blade.edgeMat.color.copy(COLOR_CONNECTING);
          blade.edgeMat.opacity = 0.45 + greenPulse * 0.3;
          blade.sideGlowMat.color.copy(COLOR_CONNECTING);
          blade.sideGlowMat.opacity = 0.24;
        } else {
          blade.ledMat.color.copy(COLOR_DIM);
          blade.edgeMat.color.copy(COLOR_OFF_LINE);
          blade.edgeMat.opacity = 0.14;
          blade.sideGlowMat.opacity = 0.0;
        }

        // 光纤粒子脉冲（活跃 MCP 为高速双向 3 粒子；已连接常规微光为慢速 1 粒子）
        if (blade.fiberCurve && !this.reducedMotion) {
          const isSolid = isOnline || isDanger || blade.pulsing;
          if (blade.pulsing) {
            for (let k = 0; k < 3 && pulseCount < MAX_PULSES; k++) {
              const pIdx = pulseCount;
              const phase = (this.pulsePhases[pIdx] + dt * 1.15) % 1;
              this.pulsePhases[pIdx] = phase;
              // 奇偶交替双向穿梭，模拟指令下发与回传
              const t = k % 2 === 0 ? 1 - phase : phase;
              blade.fiberCurve.getPointAt(t, this.tmpVec);
              const s = 1.15 + Math.sin(phase * Math.PI) * 0.65;
              this.tmpScale.set(s, s, s);
              this.tmpMat.compose(this.tmpVec, this.tmpQuat, this.tmpScale);
              this.pulseMesh.setMatrixAt(pIdx, this.tmpMat);
              this.pulseMesh.setColorAt(
                pIdx,
                blade.pulseTone === "danger" ? COLOR_RED : blade.pulseTone === "warn" ? COLOR_AMBER : COLOR_ICE,
              );
              pulseCount++;
            }
          } else if (isSolid && pulseCount < MAX_PULSES) {
            const pIdx = pulseCount;
            const speed = isDanger ? 0.55 : 0.24;
            const phase = (this.pulsePhases[pIdx] + dt * speed) % 1;
            this.pulsePhases[pIdx] = phase;
            blade.fiberCurve.getPointAt(phase, this.tmpVec);
            const s = isDanger ? 0.92 : 0.58;
            this.tmpScale.set(s, s, s);
            this.tmpMat.compose(this.tmpVec, this.tmpQuat, this.tmpScale);
            this.pulseMesh.setMatrixAt(pIdx, this.tmpMat);
            this.pulseMesh.setColorAt(pIdx, isDanger ? COLOR_RED : COLOR_CYAN);
            pulseCount++;
          }
        }
      }
    }

    const showFibers = !isSoloFocus && allRacksHome;
    this.fiberRoot.visible = showFibers;
    this.pulseMesh.visible = showFibers;
    this.pulseMesh.count = showFibers ? pulseCount : 0;
    if (showFibers && pulseCount > 0) {
      this.pulseMesh.instanceMatrix.needsUpdate = true;
      if (this.pulseMesh.instanceColor) this.pulseMesh.instanceColor.needsUpdate = true;
    }

    // 仅在交互态更新巡查鹈鹕；ambient/locked 模式隐藏并跳过空算
    let pelicanMoved = false;
    if (this.mode === "interactive") {
      this.refreshPelicanTargetCoords();
      pelicanMoved = this.patrolPelican.update(dt, this.elapsed, this.reducedMotion);
    } else if (this.patrolPelican.root.visible) {
      this.patrolPelican.root.visible = false;
    }
    return { staticMoved, pelicanMoved };
  }

  private syncPelicanTargets() {
    this.rackRoot.updateMatrixWorld(true);
    const approvalIds = new Set(this.snapshot.approvalServerIds);
    const focusKey = this.snapshot.focusedGroupKey;
    const isSoloFocus = this.mode === "interactive" && Boolean(focusKey);
    const list: PelicanTarget[] = [];
    for (const rack of this.racks) {
      if (isSoloFocus && rack.key !== focusKey) continue;
      this.tmpFrontNormal.set(Math.sin(rack.yaw), 0, Math.cos(rack.yaw)).normalize();
      for (const blade of rack.blades) {
        const frontWorldPos = new Vector3();
        blade.frontAnchor.getWorldPosition(frontWorldPos);
        list.push({
          serverId: blade.serverId,
          serverName: blade.serverName,
          rackKey: blade.rackKey,
          frontWorldPos,
          frontNormal: this.tmpFrontNormal.clone(),
          connState: blade.connState,
          highLoad: blade.highLoad,
          hasApproval: approvalIds.has(blade.serverId),
          pulsing: blade.pulsing,
          health: this.snapshot.healthMap[blade.serverId],
        });
      }
    }
    this.pelicanTargets = list;
    this.patrolPelican.syncTargets(list, this.mode, focusKey, this.snapshot.patrolCheckingId);
  }

  private refreshPelicanTargetCoords() {
    if (this.mode !== "interactive" || !this.pelicanTargets.length) return;
    this.rackRoot.updateMatrixWorld(true);
    let idx = 0;
    const focusKey = this.snapshot.focusedGroupKey;
    const isSoloFocus = Boolean(focusKey);
    for (const rack of this.racks) {
      if (isSoloFocus && rack.key !== focusKey) continue;
      const nx = Math.sin(rack.yaw);
      const nz = Math.cos(rack.yaw);
      for (const blade of rack.blades) {
        const t = this.pelicanTargets[idx++];
        if (!t || t.serverId !== blade.serverId) return;
        blade.frontAnchor.getWorldPosition(t.frontWorldPos);
        t.frontNormal.set(nx, 0, nz).normalize();
      }
    }
  }

  private projectPoint(worldPos: Vector3): { x: number; y: number; dist: number; visible: boolean } {
    this.tmpVec2.copy(worldPos);
    const dist = this.camera.position.distanceTo(this.tmpVec2);
    this.tmpVec2.project(this.camera);
    const visible = this.tmpVec2.z >= -1 && this.tmpVec2.z <= 1;
    const x = (this.tmpVec2.x * 0.5 + 0.5) * this.width;
    const y = (-this.tmpVec2.y * 0.5 + 0.5) * this.height;
    return { x, y, dist, visible };
  }

  private emitProjection(staticChanged: boolean) {
    const nexusCenterProj = this.projectPoint(NEXUS_CENTER);
    this.tmpNexusAnchor.set(NEXUS_CENTER.x, NEXUS_CENTER.y - 0.88, NEXUS_CENTER.z);
    const np = this.projectPoint(this.tmpNexusAnchor);
    const nexusScreenRadius = Math.max(58, 860 / Math.max(5, nexusCenterProj.dist));

    const racks: ProjectedRackLabel[] = [];
    const blades: ProjectedBladeLabel[] = [];

    const focusKey = this.snapshot.focusedGroupKey;
    const isSoloFocus = this.mode === "interactive" && Boolean(focusKey);

    if (staticChanged && this.mode === "interactive") {
      this.rackRoot.updateMatrixWorld(true);
      for (const rack of this.racks) {
        const hiddenByFocus = isSoloFocus && rack.key !== focusKey;
        rack.labelAnchor.getWorldPosition(this.tmpVec);
        const rp = this.projectPoint(this.tmpVec);
        const scale = MathUtils.clamp(9.2 / Math.max(4.5, rp.dist), 0.72, 1.15);
        racks.push({
          key: rack.key,
          x: rp.x,
          y: rp.y,
          scale,
          visible: rp.visible && !hiddenByFocus,
          zIndex: Math.max(1, Math.round(100 - rp.dist * 4)),
        });

        for (const blade of rack.blades) {
          blade.frontAnchor.getWorldPosition(this.tmpVec);
          const bp = this.projectPoint(this.tmpVec);

          // 投影 3D 贴纸面板的四边中点，精确计算屏幕空间透明无障碍热区尺寸
          blade.frontLabelMesh.localToWorld(this.tmpLocalPt.set(-0.92, 0, 0));
          const leftScr = this.projectPoint(this.tmpLocalPt);
          blade.frontLabelMesh.localToWorld(this.tmpLocalPt.set(0.92, 0, 0));
          const rightScr = this.projectPoint(this.tmpLocalPt);
          blade.frontLabelMesh.localToWorld(this.tmpLocalPt.set(0, 0.195, 0));
          const topScr = this.projectPoint(this.tmpLocalPt);
          blade.frontLabelMesh.localToWorld(this.tmpLocalPt.set(0, -0.195, 0));
          const botScr = this.projectPoint(this.tmpLocalPt);

          const projWidth = Math.max(60, Math.hypot(rightScr.x - leftScr.x, rightScr.y - leftScr.y));
          const projHeight = Math.max(20, Math.hypot(botScr.x - topScr.x, botScr.y - topScr.y));
          const bScale = MathUtils.clamp(10.0 / Math.max(4.2, bp.dist), 0.68, 1.18);
          const relYaw = isSoloFocus ? 0 : MathUtils.radToDeg(blade.baseYaw - this.orbitYaw) * 0.25;
          const behindNexus = bp.dist > nexusCenterProj.dist + 0.4;
          const nearNexus = !isSoloFocus && behindNexus && nexusCenterProj.visible && Math.hypot(bp.x - nexusCenterProj.x, bp.y - nexusCenterProj.y) < nexusScreenRadius + 24;
          blades.push({
            serverId: blade.serverId,
            rackKey: blade.rackKey,
            x: bp.x,
            y: bp.y,
            width: projWidth,
            height: projHeight,
            scale: bScale,
            visible: bp.visible && !nearNexus && !hiddenByFocus,
            zIndex: Math.max(2, Math.round(140 - bp.dist * 4)) + (blade.selected ? 25 : 0),
            opacity: hiddenByFocus ? 0 : 1,
            yawDeg: MathUtils.clamp(relYaw, -14, 14),
            pulled: blade.selected || blade.highlighted,
          });
        }
      }
    }

    const ps = this.patrolPelican.state;
    const pp = ps.visible ? this.projectPoint(ps.worldHeadPos) : { x: 0, y: 0, visible: false };

    this.onProjected({
      width: this.width,
      height: this.height,
      staticChanged,
      nexus: {
        x: np.x,
        y: np.y,
        coreX: nexusCenterProj.x,
        coreY: nexusCenterProj.y,
        visible: np.visible && this.mode !== "locked" && !this.focusFadeActive,
        scale: MathUtils.clamp(9.6 / Math.max(4.5, np.dist), 0.76, 1.12),
      },
      pelican: {
        x: pp.x,
        y: pp.y,
        visible: pp.visible && ps.visible && this.mode === "interactive",
        phase: ps.phase,
        tone: ps.tone,
        serverId: ps.serverId,
        rackKey: ps.rackKey,
        serverName: ps.serverName,
        statusText: ps.statusText,
      },
      racks,
      blades,
    });
  }

  public dispose() {
    if (this.disposed) return;
    this.disposed = true;
    this.stopLoop();
    this.resizeObserver.disconnect();
    document.removeEventListener("visibilitychange", this.handleVisibilityChange);
    this.reducedMotionQuery.removeEventListener("change", this.handleReducedMotionChange);
    this.canvas.removeEventListener("webglcontextlost", this.handleContextLost);
    this.canvas.removeEventListener("webglcontextrestored", this.handleContextRestored);
    this.canvas.removeEventListener("pointerdown", this.handlePointerDown);
    window.removeEventListener("pointermove", this.handlePointerMove);
    window.removeEventListener("pointerup", this.handlePointerUp);
    window.removeEventListener("pointercancel", this.handlePointerUp);
    this.canvas.removeEventListener("wheel", this.handleWheel);

    this.clearDynamicObjects();
    this.patrolPelican.dispose();
    this.pulseMesh.dispose();
    for (const g of this.sharedGeos) g.dispose();
    for (const m of this.sharedMats) m.dispose();
    for (const t of this.sharedTextures) t.dispose();
    this.renderer.dispose();
  }
}
