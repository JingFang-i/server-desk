// ServerDesk 3D 地面摇摆巡查鹈鹕（纯 TypeScript / Three.js，脱离 Vue 响应式）。
// 造型与行为：
// - 双脚蹼踩地直立，圆滚滚奶油白肚皮、橙金长喙与标志性喉囊、珊瑚红围巾与飘带；
// - 在机房地面一摇一摆走路巡查，绕开前景「AI 核心中枢」光球；
// - 右翼手持 3D 金属手电筒，停在机柜前时抬头并用体积光束精准扫视目标刀片；
// - 无紧急告警时巡查 2 台会溜达到前景空地偷懒：交替在地上打盹睡觉（Zzz）与戴发光耳机听歌（♪♫）；
// - 一旦出现告警/待审批/MCP 脉冲，或被用户点击/点「叫醒」/点「检测」，立刻起身回到岗位。
// 安全约定：自动巡查仅消费本地已有的连接态与健康快照，绝不主动发起 SSH。
import {
  AdditiveBlending,
  BoxGeometry,
  BufferGeometry,
  CanvasTexture,
  CircleGeometry,
  ConeGeometry,
  CylinderGeometry,
  DoubleSide,
  Group,
  Material,
  MathUtils,
  Mesh,
  MeshBasicMaterial,
  MeshStandardMaterial,
  PointLight,
  Quaternion,
  SRGBColorSpace,
  Scene,
  SphereGeometry,
  Sprite,
  SpriteMaterial,
  TorusGeometry,
  Vector3,
} from "three";
import type { GridConnState, GridHealthInfo } from "../components/ServerOpticalGrid.vue";
import type { StageMode } from "../stores/spatial";

export type PelicanPhase =
  | "idle"
  | "walking"
  | "scanning"
  | "reporting"
  | "checking"
  | "sleeping"
  | "listening";

export type PelicanTone = "ok" | "warn" | "danger" | "muted" | "scan" | "slack";

export interface PelicanTarget {
  serverId: string;
  serverName: string;
  rackKey: string;
  frontWorldPos: Vector3;
  frontNormal: Vector3;
  connState: GridConnState;
  highLoad: boolean;
  hasApproval: boolean;
  pulsing: boolean;
  health?: GridHealthInfo;
}

export interface PelicanStateOutput {
  visible: boolean;
  worldHeadPos: Vector3;
  phase: PelicanPhase;
  tone: PelicanTone;
  serverId: string | null;
  rackKey: string | null;
  serverName: string;
  statusText: string;
}

const NEXUS_POS = new Vector3(0, 1.02, 2.35);
const WORLD_UP = new Vector3(0, 1, 0);
const LOCAL_X = new Vector3(1, 0, 0);
const FORWARD_Z = new Vector3(0, 0, 1);

const HEX_SCAN = 0x7ce9ff;
const HEX_FLASH_WARM = 0xfff0b8;
const HEX_OK = 0x34d399;
const HEX_WARN = 0xffbe5c;
const HEX_DANGER = 0xff4d6a;
const HEX_MUTED = 0x89b2de;
const HEX_SLACK = 0xc4b5fd;

function toneHex(tone: PelicanTone): number {
  switch (tone) {
    case "ok": return HEX_OK;
    case "warn": return HEX_WARN;
    case "danger": return HEX_DANGER;
    case "muted": return HEX_MUTED;
    case "slack": return HEX_SLACK;
    default: return HEX_FLASH_WARM;
  }
}

function createGlyphTexture(text: string, color: string, glow: string): CanvasTexture {
  const size = 128;
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d")!;
  ctx.clearRect(0, 0, size, size);
  ctx.font = "bold 78px -apple-system, BlinkMacSystemFont, 'Segoe UI', 'PingFang SC', 'Microsoft YaHei', 'Noto Sans CJK SC', 'Noto Sans Symbols2', 'DejaVu Sans', sans-serif";
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.shadowColor = glow;
  ctx.shadowBlur = 18;
  ctx.fillStyle = color;
  ctx.fillText(text, size / 2, size / 2 + 4);
  const tex = new CanvasTexture(canvas);
  tex.colorSpace = SRGBColorSpace;
  tex.needsUpdate = true;
  return tex;
}

export class PatrolPelican {
  public readonly root = new Group();
  public readonly hitMesh: Mesh;
  public readonly state: PelicanStateOutput = {
    visible: false,
    worldHeadPos: new Vector3(),
    phase: "idle",
    tone: "scan",
    serverId: null,
    rackKey: null,
    serverName: "",
    statusText: "",
  };

  private scene: Scene;
  private geos: BufferGeometry[] = [];
  private mats: Material[] = [];
  private textures: CanvasTexture[] = [];

  private bodyGroup = new Group();
  private headGroup = new Group();
  private leftLeg = new Group();
  private rightLeg = new Group();
  private leftWing = new Group();
  private rightWing = new Group();
  private scarfTail1!: Mesh;
  private scarfTail2!: Mesh;
  private eyelidL!: Mesh;
  private eyelidR!: Mesh;
  private headphoneGroup = new Group();
  private headphoneGlowMat!: MeshBasicMaterial;

  // 手持 3D 手电筒与体积光束（挂载在右翼手腕末端，实时瞄准机架刀片）
  private flashlightGroup = new Group();
  private lensMat!: MeshBasicMaterial;
  private beamConeMat!: MeshBasicMaterial;
  private beamCoreMat!: MeshBasicMaterial;
  private beamCone!: Mesh;
  private beamCore!: Mesh;
  private beamSpot!: Mesh;
  private beamSpotMat!: MeshBasicMaterial;
  private beamLight!: PointLight;
  private beamOriginWorld = new Vector3();

  // 偷懒氛围精灵（Zzz 与 ♪♫）
  private zzzSprites: Sprite[] = [];
  private noteSprites: Sprite[] = [];
  private shadowMat!: MeshBasicMaterial;

  // 巡查与偷懒状态机（零每帧对象分配）
  private mode: StageMode = "locked";
  private focusedGroupKey: string | null = null;
  private checkingServerId: string | null = null;
  private targets: PelicanTarget[] = [];
  private currentTarget: PelicanTarget | null = null;
  private visitedIds = new Set<string>();
  private phase: PelicanPhase = "idle";
  private walkNextPhase: "scanning" | "checking" | "sleeping" | "listening" = "scanning";
  private phaseTimer = 0;
  private walkDuration = 2.0;
  private patrolsSinceBreak = 0;
  private nextSlackKind: "sleeping" | "listening" = "sleeping";
  private slackSide = -1;
  private wakeHopTimer = 0;
  private initializedPos = false;
  private ambientAngle = 0;
  private flashlightAimLen = 1.9;

  private pStart = new Vector3();
  private pCtrl = new Vector3();
  private pEnd = new Vector3();
  private tmpPos = new Vector3();
  private tmpNext = new Vector3();
  private tmpDir = new Vector3();
  private tmpAimDir = new Vector3();
  private tmpAimWorld = new Vector3();
  private tmpRight = new Vector3();
  private tmpLook = new Vector3();
  private tmpLocalTarget = new Vector3();
  private tmpQuat = new Quaternion();
  private tmpParentQuat = new Quaternion();
  private tmpAimQuat = new Quaternion();
  private tmpPitchQuat = new Quaternion();
  private tmpYawQuat = new Quaternion();
  private tmpEulerVec = new Vector3();

  constructor(scene: Scene) {
    this.scene = scene;
    // 立姿整体缩放 0.62，双脚底端精确贴地 y = 0
    this.root.scale.setScalar(0.62);
    this.root.visible = false;
    this.hitMesh = this.buildModel();
    this.scene.add(this.root);
    this.scene.add(this.beamSpot);
  }

  private trackGeo<T extends BufferGeometry>(g: T): T {
    this.geos.push(g);
    return g;
  }

  private trackMat<T extends Material>(m: T): T {
    this.mats.push(m);
    return m;
  }

  private trackTex(t: CanvasTexture): CanvasTexture {
    this.textures.push(t);
    return t;
  }

  private buildModel(): Mesh {
    const featherMat = this.trackMat(new MeshStandardMaterial({
      color: "#fff3d8",
      roughness: 0.44,
      metalness: 0.03,
      emissive: "#2f2618",
      emissiveIntensity: 0.34,
    }));
    const bellyMat = this.trackMat(new MeshStandardMaterial({
      color: "#fffaf0",
      roughness: 0.46,
      metalness: 0.02,
      emissive: "#342a1b",
      emissiveIntensity: 0.3,
    }));
    const shadeFeatherMat = this.trackMat(new MeshStandardMaterial({
      color: "#ddd0b4",
      roughness: 0.5,
      metalness: 0.04,
      emissive: "#241d12",
      emissiveIntensity: 0.24,
    }));
    const beakMat = this.trackMat(new MeshStandardMaterial({
      color: "#f5a623",
      roughness: 0.35,
      metalness: 0.08,
      emissive: "#4f2c00",
      emissiveIntensity: 0.26,
    }));
    const pouchMat = this.trackMat(new MeshStandardMaterial({
      color: "#f2bc5c",
      roughness: 0.4,
      metalness: 0.04,
      emissive: "#523100",
      emissiveIntensity: 0.24,
    }));
    const scarfMat = this.trackMat(new MeshStandardMaterial({
      color: "#ee8866",
      roughness: 0.52,
      metalness: 0.02,
      emissive: "#4a1c10",
      emissiveIntensity: 0.3,
    }));
    const scarfDarkMat = this.trackMat(new MeshStandardMaterial({
      color: "#de6e53",
      roughness: 0.56,
      metalness: 0.02,
      emissive: "#3b140b",
      emissiveIntensity: 0.24,
    }));
    const eyeMat = this.trackMat(new MeshStandardMaterial({
      color: "#14212e",
      roughness: 0.14,
      metalness: 0.2,
    }));
    const glintMat = this.trackMat(new MeshBasicMaterial({ color: "#ffffff" }));
    const metalDarkMat = this.trackMat(new MeshStandardMaterial({
      color: "#22324a",
      roughness: 0.32,
      metalness: 0.78,
    }));
    const metalSilverMat = this.trackMat(new MeshStandardMaterial({
      color: "#b4c9e0",
      roughness: 0.22,
      metalness: 0.85,
    }));

    // 贴地柔和投影圆盘
    const shadowGeo = this.trackGeo(new CircleGeometry(0.58, 24));
    this.shadowMat = this.trackMat(new MeshBasicMaterial({
      color: 0x02060e,
      transparent: true,
      opacity: 0.48,
      depthWrite: false,
    }));
    const shadowMesh = new Mesh(shadowGeo, this.shadowMat);
    shadowMesh.rotation.x = -Math.PI / 2;
    shadowMesh.position.y = 0.015;
    this.root.add(shadowMesh);

    // 左右腿与宽大脚蹼（枢轴在髋部 y = 0.30，脚底贴近 y = 0）
    const shinGeo = this.trackGeo(new CylinderGeometry(0.055, 0.06, 0.24, 10));
    const footGeo = this.trackGeo(new BoxGeometry(0.24, 0.065, 0.38));

    const buildLeg = (legGroup: Group, x: number) => {
      legGroup.position.set(x, 0.3, 0.02);
      const shin = new Mesh(shinGeo, beakMat);
      shin.position.set(0, -0.13, 0);
      const foot = new Mesh(footGeo, beakMat);
      foot.position.set(0, -0.265, 0.1);
      legGroup.add(shin, foot);
      this.root.add(legGroup);
    };
    buildLeg(this.leftLeg, -0.19);
    buildLeg(this.rightLeg, 0.19);

    // 胖乎乎直立躯干组（枢轴在 y = 0.34，一摇一摆时绕底部中心自然左右晃）
    this.bodyGroup.position.set(0, 0.34, 0);

    const torsoGeo = this.trackGeo(new SphereGeometry(0.46, 20, 16));
    const torso = new Mesh(torsoGeo, featherMat);
    torso.scale.set(0.98, 1.15, 0.92);
    torso.position.set(0, 0.44, 0);
    this.bodyGroup.add(torso);

    const bellyGeo = this.trackGeo(new SphereGeometry(0.37, 18, 14));
    const belly = new Mesh(bellyGeo, bellyMat);
    belly.scale.set(0.92, 1.04, 0.62);
    belly.position.set(0, 0.4, 0.24);
    this.bodyGroup.add(belly);

    // 小翘尾羽
    const tailGeo = this.trackGeo(new ConeGeometry(0.16, 0.38, 8));
    const tail = new Mesh(tailGeo, shadeFeatherMat);
    tail.position.set(0, 0.24, -0.46);
    tail.rotation.set(-Math.PI * 0.4, 0, 0);
    this.bodyGroup.add(tail);

    // 珊瑚红围巾环 + 两条后飘丝带
    const scarfRingGeo = this.trackGeo(new TorusGeometry(0.28, 0.068, 10, 26));
    const scarfRing = new Mesh(scarfRingGeo, scarfMat);
    scarfRing.position.set(0, 0.88, 0.06);
    scarfRing.rotation.x = Math.PI * 0.48;
    this.bodyGroup.add(scarfRing);

    const ribbonGeo = this.trackGeo(new BoxGeometry(0.13, 0.036, 0.42));
    this.scarfTail1 = new Mesh(ribbonGeo, scarfDarkMat);
    this.scarfTail1.position.set(-0.22, 0.74, -0.24);
    this.scarfTail1.rotation.set(0.68, 0.34, 0.14);
    this.scarfTail2 = new Mesh(ribbonGeo, scarfMat);
    this.scarfTail2.position.set(-0.08, 0.78, -0.28);
    this.scarfTail2.rotation.set(0.76, 0.14, -0.06);
    this.bodyGroup.add(this.scarfTail1, this.scarfTail2);

    // 左翼（平时收拢轻晃平衡）
    const wingGeo = this.trackGeo(new SphereGeometry(0.26, 16, 12));
    const lWingMesh = new Mesh(wingGeo, shadeFeatherMat);
    lWingMesh.scale.set(0.42, 1.48, 0.78);
    lWingMesh.position.set(-0.08, -0.22, 0.02);
    this.leftWing.position.set(-0.44, 0.66, 0.02);
    this.leftWing.add(lWingMesh);
    this.bodyGroup.add(this.leftWing);

    // 右翼（握持 3D 手电筒！）
    const rWingMesh = new Mesh(wingGeo, shadeFeatherMat);
    rWingMesh.scale.set(0.42, 1.48, 0.78);
    rWingMesh.position.set(0.08, -0.22, 0.02);
    this.rightWing.position.set(0.44, 0.66, 0.02);
    this.rightWing.add(rWingMesh);

    // 3D 手电筒模型（挂在右翼下方前端，方便举起瞄准机架）
    const gripGeo = this.trackGeo(new CylinderGeometry(0.062, 0.068, 0.34, 14));
    gripGeo.rotateX(Math.PI / 2);
    const grip = new Mesh(gripGeo, metalDarkMat);
    grip.position.set(0, 0, 0.06);

    const headBezelGeo = this.trackGeo(new CylinderGeometry(0.115, 0.072, 0.14, 16));
    headBezelGeo.rotateX(Math.PI / 2);
    const headBezel = new Mesh(headBezelGeo, metalSilverMat);
    headBezel.position.set(0, 0, 0.27);

    const btnGeo = this.trackGeo(new BoxGeometry(0.04, 0.028, 0.065));
    const switchBtn = new Mesh(btnGeo, scarfMat);
    switchBtn.position.set(0, 0.065, 0.12);

    const lensGeo = this.trackGeo(new CircleGeometry(0.095, 16));
    this.lensMat = this.trackMat(new MeshBasicMaterial({
      color: HEX_FLASH_WARM,
      transparent: true,
      opacity: 0.92,
    }));
    const lens = new Mesh(lensGeo, this.lensMat);
    lens.position.set(0, 0, 0.344);

    // 体积手电筒光锥（外层柔光 + 内层亮芯，沿 +Z 射出）
    const beamOuterGeo = this.trackGeo(new ConeGeometry(0.42, 1.0, 24, 1, true));
    beamOuterGeo.translate(0, -0.5, 0);
    beamOuterGeo.rotateX(-Math.PI / 2);
    this.beamConeMat = this.trackMat(new MeshBasicMaterial({
      color: HEX_FLASH_WARM,
      transparent: true,
      opacity: 0,
      side: DoubleSide,
      blending: AdditiveBlending,
      depthWrite: false,
    }));
    this.beamCone = new Mesh(beamOuterGeo, this.beamConeMat);
    this.beamCone.position.set(0, 0, 0.35);

    const beamCoreGeo = this.trackGeo(new ConeGeometry(0.24, 1.0, 18, 1, true));
    beamCoreGeo.translate(0, -0.5, 0);
    beamCoreGeo.rotateX(-Math.PI / 2);
    this.beamCoreMat = this.trackMat(new MeshBasicMaterial({
      color: 0xffffff,
      transparent: true,
      opacity: 0,
      side: DoubleSide,
      blending: AdditiveBlending,
      depthWrite: false,
    }));
    this.beamCore = new Mesh(beamCoreGeo, this.beamCoreMat);
    this.beamCore.position.set(0, 0, 0.35);

    this.beamLight = new PointLight(HEX_FLASH_WARM, 0, 4.4, 1.4);
    this.beamLight.position.set(0, 0, 0.85);

    this.flashlightGroup.position.set(0.14, -0.34, 0.16);
    this.flashlightGroup.add(grip, headBezel, switchBtn, lens, this.beamCone, this.beamCore, this.beamLight);
    this.rightWing.add(this.flashlightGroup);
    this.bodyGroup.add(this.rightWing);

    // 贴在目标刀片表面的圆形手电筒光斑（直接加入 scene，避免被旋转缩放扭曲）
    const spotGeo = this.trackGeo(new CircleGeometry(0.36, 24));
    this.beamSpotMat = this.trackMat(new MeshBasicMaterial({
      color: HEX_FLASH_WARM,
      transparent: true,
      opacity: 0,
      blending: AdditiveBlending,
      depthWrite: false,
      side: DoubleSide,
    }));
    this.beamSpot = new Mesh(spotGeo, this.beamSpotMat);
    this.beamSpot.visible = false;

    // 头部组：圆头 + 小羽冠 + 长喙 + 饱满喉囊 + 可闭眼皮 + 3D 头戴式耳机
    this.headGroup.position.set(0, 1.06, 0.08);

    const headGeo = this.trackGeo(new SphereGeometry(0.285, 20, 16));
    const headMesh = new Mesh(headGeo, featherMat);
    this.headGroup.add(headMesh);

    const crestGeo = this.trackGeo(new ConeGeometry(0.065, 0.2, 7));
    const crest = new Mesh(crestGeo, shadeFeatherMat);
    crest.position.set(0, 0.26, -0.15);
    crest.rotation.x = -0.82;
    this.headGroup.add(crest);

    // 上喙与下垂大喉囊
    const beakGeo = this.trackGeo(new ConeGeometry(0.135, 0.78, 14));
    const beak = new Mesh(beakGeo, beakMat);
    beak.rotation.x = Math.PI / 2 + 0.06;
    beak.scale.set(1.06, 1, 0.56);
    beak.position.set(0, -0.02, 0.54);
    this.headGroup.add(beak);

    const pouchGeo = this.trackGeo(new SphereGeometry(0.2, 16, 12));
    const pouch = new Mesh(pouchGeo, pouchMat);
    pouch.scale.set(0.68, 0.88, 1.88);
    pouch.position.set(0, -0.15, 0.46);
    pouch.rotation.x = 0.08;
    this.headGroup.add(pouch);

    // 双眼 + 高光 + 可闭合奶油白眼皮
    const eyeGeo = this.trackGeo(new SphereGeometry(0.052, 12, 10));
    const glintGeo = this.trackGeo(new SphereGeometry(0.018, 6, 6));
    const lidGeo = this.trackGeo(new BoxGeometry(0.13, 0.032, 0.06));
    const eyeL = new Mesh(eyeGeo, eyeMat);
    eyeL.position.set(-0.165, 0.08, 0.2);
    const glintL = new Mesh(glintGeo, glintMat);
    glintL.position.set(-0.18, 0.098, 0.242);
    const eyeR = new Mesh(eyeGeo, eyeMat);
    eyeR.position.set(0.165, 0.08, 0.2);
    const glintR = new Mesh(glintGeo, glintMat);
    glintR.position.set(0.18, 0.098, 0.242);

    this.eyelidL = new Mesh(lidGeo, shadeFeatherMat);
    this.eyelidL.position.set(-0.165, 0.09, 0.235);
    this.eyelidL.rotation.set(0.12, -0.45, -0.12);
    this.eyelidL.visible = false;
    this.eyelidR = new Mesh(lidGeo, shadeFeatherMat);
    this.eyelidR.position.set(0.165, 0.09, 0.235);
    this.eyelidR.rotation.set(0.12, 0.45, 0.12);
    this.eyelidR.visible = false;
    this.headGroup.add(eyeL, glintL, eyeR, glintR, this.eyelidL, this.eyelidR);

    // 3D 头戴式发光耳机（听歌摸鱼时自动戴上）
    const bandGeo = this.trackGeo(new TorusGeometry(0.32, 0.038, 10, 28, Math.PI));
    const band = new Mesh(bandGeo, metalDarkMat);
    band.position.set(0, 0.04, -0.02);
    this.headphoneGroup.add(band);

    const cupGeo = this.trackGeo(new CylinderGeometry(0.125, 0.125, 0.085, 18));
    cupGeo.rotateZ(Math.PI / 2);
    const ringGeo = this.trackGeo(new TorusGeometry(0.112, 0.018, 8, 20));
    ringGeo.rotateY(Math.PI / 2);
    this.headphoneGlowMat = this.trackMat(new MeshBasicMaterial({
      color: 0x7ce9ff,
      transparent: true,
      opacity: 0.95,
      blending: AdditiveBlending,
      depthWrite: false,
    }));

    const cupL = new Mesh(cupGeo, metalDarkMat);
    cupL.position.set(-0.31, 0.03, -0.02);
    const ringL = new Mesh(ringGeo, this.headphoneGlowMat);
    ringL.position.set(-0.356, 0.03, -0.02);
    const cupR = new Mesh(cupGeo, metalDarkMat);
    cupR.position.set(0.31, 0.03, -0.02);
    const ringR = new Mesh(ringGeo, this.headphoneGlowMat);
    ringR.position.set(0.356, 0.03, -0.02);

    this.headphoneGroup.add(cupL, ringL, cupR, ringR);
    this.headphoneGroup.visible = false;
    this.headGroup.add(this.headphoneGroup);

    this.bodyGroup.add(this.headGroup);

    // 飘浮 Zzz 与 ♪/♫ 精灵（挂在 bodyGroup 上，自动随鹈鹕位置）
    const zTex = this.trackTex(createGlyphTexture("Z", "#a5d8ff", "#38bdf8"));
    for (let i = 0; i < 3; i++) {
      const mat = this.trackMat(new SpriteMaterial({
        map: zTex,
        transparent: true,
        opacity: 0,
        depthWrite: false,
      }));
      const sp = new Sprite(mat);
      sp.visible = false;
      this.bodyGroup.add(sp);
      this.zzzSprites.push(sp);
    }

    const nTex1 = this.trackTex(createGlyphTexture("♪", "#c4b5fd", "#7ce9ff"));
    const nTex2 = this.trackTex(createGlyphTexture("♫", "#7ce9ff", "#c4b5fd"));
    for (let i = 0; i < 3; i++) {
      const mat = this.trackMat(new SpriteMaterial({
        map: i % 2 === 0 ? nTex1 : nTex2,
        transparent: true,
        opacity: 0,
        depthWrite: false,
      }));
      const sp = new Sprite(mat);
      sp.visible = false;
      this.bodyGroup.add(sp);
      this.noteSprites.push(sp);
    }

    // 覆盖整只立姿鹈鹕的不可见点击命中球
    const hitGeo = this.trackGeo(new SphereGeometry(0.86, 12, 12));
    const hitMat = this.trackMat(new MeshBasicMaterial({
      transparent: true,
      opacity: 0,
      depthWrite: false,
    }));
    const hitMesh = new Mesh(hitGeo, hitMat);
    hitMesh.position.set(0, 0.78, 0.08);
    hitMesh.userData = { isPelican: true };
    this.root.add(hitMesh);

    this.root.add(this.bodyGroup);
    return hitMesh;
  }

  public isSlacking(): boolean {
    return this.phase === "sleeping" || this.phase === "listening";
  }

  public wakeUp() {
    if (!this.isSlacking() && this.walkNextPhase !== "sleeping" && this.walkNextPhase !== "listening") return;
    this.patrolsSinceBreak = 0;
    this.wakeHopTimer = 0.42;
    this.eyelidL.visible = false;
    this.eyelidR.visible = false;
    this.headphoneGroup.visible = false;
    this.hideAtmosphereSprites();
    const next = this.pickNextTarget();
    if (next) {
      this.startWalkToTarget(next, "scanning");
    } else {
      this.phase = "idle";
    }
    this.syncOutput();
  }

  private hideAtmosphereSprites() {
    for (const sp of this.zzzSprites) sp.visible = false;
    for (const sp of this.noteSprites) sp.visible = false;
  }

  private hasUrgentTarget(): boolean {
    return this.targets.some((t) => t.connState === "error" || t.highLoad || t.hasApproval || t.pulsing);
  }

  public syncTargets(
    targets: PelicanTarget[],
    mode: StageMode,
    focusedGroupKey: string | null,
    checkingServerId: string | null,
  ) {
    this.mode = mode;
    const focusChanged = focusedGroupKey !== this.focusedGroupKey;
    this.focusedGroupKey = focusedGroupKey;
    this.checkingServerId = checkingServerId;
    this.targets = targets;

    if (mode === "locked") {
      this.root.visible = false;
      this.beamSpot.visible = false;
      this.beamLight.intensity = 0;
      this.hideAtmosphereSprites();
      this.currentTarget = null;
      this.phase = "idle";
      this.state.visible = false;
      this.state.serverId = null;
      this.state.rackKey = null;
      this.state.serverName = "";
      this.state.statusText = "";
      return;
    }

    if (mode === "ambient") {
      this.root.visible = targets.length > 0;
      this.beamSpot.visible = false;
      this.beamConeMat.opacity = 0;
      this.beamCoreMat.opacity = 0;
      this.beamLight.intensity = 0;
      this.headphoneGroup.visible = false;
      this.hideAtmosphereSprites();
      this.state.visible = false;
      return;
    }

    if (!targets.length) {
      this.root.visible = false;
      this.beamSpot.visible = false;
      this.beamLight.intensity = 0;
      this.hideAtmosphereSprites();
      this.currentTarget = null;
      this.state.visible = false;
      this.state.serverId = null;
      this.state.rackKey = null;
      this.state.statusText = "";
      return;
    }

    this.root.visible = true;

    // 1. 用户显式触发「检测」时立刻起身走向目标服务器
    if (checkingServerId) {
      const checkTarget = targets.find((t) => t.serverId === checkingServerId);
      if (checkTarget) {
        const same = this.currentTarget?.serverId === checkTarget.serverId;
        this.currentTarget = checkTarget;
        this.patrolsSinceBreak = 0;
        if (!same || focusChanged || this.isSlacking()) {
          this.startWalkToTarget(checkTarget, "checking");
        } else if (this.phase !== "walking") {
          this.phase = "checking";
        }
        this.syncOutput();
        return;
      }
    } else if (this.phase === "checking" && this.currentTarget) {
      this.phase = "reporting";
      this.phaseTimer = 0;
    }

    // 2. 若正在偷懒但突然出现告警/待审批/MCP 脉冲，立刻醒来去巡查
    if (this.isSlacking() && this.hasUrgentTarget()) {
      this.wakeUp();
      return;
    }

    // 3. 若处于偷懒状态且切换了单机架聚焦，平滑重新选摸鱼点
    if (this.isSlacking() || (this.phase === "walking" && (this.walkNextPhase === "sleeping" || this.walkNextPhase === "listening"))) {
      if (focusChanged) {
        this.computeSlackSpot(this.pEnd);
        this.startWalkToPoint(this.pEnd, this.isSlacking() ? this.phase as "sleeping" | "listening" : this.walkNextPhase);
      }
      this.syncOutput();
      return;
    }

    // 4. 当前目标仍可见则原地更新其最新状态
    if (this.currentTarget) {
      const refreshed = targets.find((t) => t.serverId === this.currentTarget!.serverId);
      if (refreshed) {
        this.currentTarget = refreshed;
        if (focusChanged) {
          this.computeStandPoint(refreshed, this.pEnd);
          this.root.position.copy(this.pEnd);
        }
        this.syncOutput();
        return;
      }
    }

    // 5. 初始化落地：直接站在首台优先目标前举手电筒扫视
    const next = this.pickNextTarget();
    if (next) {
      if (!this.initializedPos) {
        this.initializedPos = true;
        this.currentTarget = next;
        this.computeStandPoint(next, this.pEnd);
        this.root.position.copy(this.pEnd);
        this.orientToward(next.frontWorldPos, 1);
        this.phase = "scanning";
        this.phaseTimer = 0.2;
      } else {
        this.startWalkToTarget(next, "scanning");
      }
    }
    this.syncOutput();
  }

  private pickNextTarget(): PelicanTarget | null {
    if (!this.targets.length) return null;
    if (this.visitedIds.size >= this.targets.length) {
      this.visitedIds.clear();
    }
    const unvisited = this.targets.filter((t) => !this.visitedIds.has(t.serverId));
    const pool = unvisited.length ? unvisited : this.targets;

    const priorityScore = (t: PelicanTarget) => {
      if (t.connState === "error") return 4;
      if (t.highLoad) return 3;
      if (t.hasApproval) return 2;
      if (t.pulsing) return 1;
      return 0;
    };

    let chosen = pool[0];
    let bestScore = priorityScore(chosen);
    for (let i = 1; i < pool.length; i++) {
      const sc = priorityScore(pool[i]);
      if (sc > bestScore) {
        bestScore = sc;
        chosen = pool[i];
      }
    }
    this.visitedIds.add(chosen.serverId);
    return chosen;
  }

  /** 计算目标机柜前侧方地面站立点（严格 y = 0，避开 AI 核心中枢与贴纸中心） */
  private computeStandPoint(target: PelicanTarget, out: Vector3) {
    this.tmpRight.crossVectors(WORLD_UP, target.frontNormal).normalize();
    if (this.focusedGroupKey) {
      out.set(
        target.frontWorldPos.x + target.frontNormal.x * 1.48 + this.tmpRight.x * 1.56,
        0,
        target.frontWorldPos.z + target.frontNormal.z * 1.48 + this.tmpRight.z * 1.56,
      );
      return;
    }
    const sideSign = target.frontWorldPos.x > 0.2 ? -1 : 1;
    out.set(
      target.frontWorldPos.x + target.frontNormal.x * 1.62 + this.tmpRight.x * sideSign * 0.92,
      0,
      target.frontWorldPos.z + target.frontNormal.z * 1.62 + this.tmpRight.z * sideSign * 0.92,
    );
    // 若站位太靠近 AI 核心中枢地面圆域，向外侧推开避免穿模
    const dx = out.x - NEXUS_POS.x;
    const dz = out.z - NEXUS_POS.z;
    const d = Math.hypot(dx, dz);
    if (d < 1.68) {
      const nx = d > 0.01 ? dx / d : sideSign;
      const nz = d > 0.01 ? dz / d : 0.4;
      out.x = NEXUS_POS.x + nx * 1.72;
      out.z = NEXUS_POS.z + nz * 1.72;
    }
  }

  /** 计算前景黄金空地偷懒点（严格 y = 0，完整露出坐姿与脚蹼，避开侧栏/底栏/光球/机架文字） */
  private computeSlackSpot(out: Vector3) {
    if (this.focusedGroupKey) {
      out.set(1.95, 0, 1.85);
      return;
    }
    this.slackSide = this.slackSide > 0 ? -1 : 1;
    // 收至 z = 1.25 确保整只坐姿鹈鹕与橙色大脚蹼完整落在底栏之上
    const x = this.slackSide > 0 ? 2.65 : -1.95;
    out.set(x, 0, 1.25);
  }

  private startWalkToTarget(target: PelicanTarget, nextPhase: "scanning" | "checking") {
    this.currentTarget = target;
    this.computeStandPoint(target, this.pEnd);
    this.startWalkToPoint(this.pEnd, nextPhase);
  }

  private startWalkToPoint(dest: Vector3, nextPhase: "scanning" | "checking" | "sleeping" | "listening") {
    this.pStart.set(this.root.position.x, 0, this.root.position.z);
    this.pEnd.set(dest.x, 0, dest.z);
    this.walkNextPhase = nextPhase;

    // 水平二次贝塞尔路径：若中点穿过 AI 核心中枢圆域，向前景侧优雅绕开
    this.pCtrl.lerpVectors(this.pStart, this.pEnd, 0.5);
    this.pCtrl.y = 0;
    const dx = this.pCtrl.x - NEXUS_POS.x;
    const dz = this.pCtrl.z - NEXUS_POS.z;
    const d = Math.hypot(dx, dz);
    if (d < 1.85) {
      const pushSide = this.pCtrl.x >= 0 ? 1 : -1;
      this.pCtrl.x = NEXUS_POS.x + pushSide * 1.65;
      this.pCtrl.z = NEXUS_POS.z + 1.48;
    }

    const dist = this.pStart.distanceTo(this.pEnd);
    this.walkDuration = MathUtils.clamp(dist * 0.62, 1.0, 2.8);
    this.phase = "walking";
    this.phaseTimer = 0;
  }

  private evalQuadBezier(t: number, out: Vector3) {
    const inv = 1 - t;
    out.set(
      inv * inv * this.pStart.x + 2 * inv * t * this.pCtrl.x + t * t * this.pEnd.x,
      0,
      inv * inv * this.pStart.z + 2 * inv * t * this.pCtrl.z + t * t * this.pEnd.z,
    );
  }

  private orientToward(point: Vector3, lerpAmt: number) {
    this.tmpDir.set(point.x - this.root.position.x, 0, point.z - this.root.position.z);
    if (this.tmpDir.lengthSq() < 0.0004) return;
    const yaw = Math.atan2(this.tmpDir.x, this.tmpDir.z);
    this.tmpQuat.setFromAxisAngle(WORLD_UP, yaw);
    this.root.quaternion.slerp(this.tmpQuat, lerpAmt);
  }

  private computeTone(): PelicanTone {
    if (this.phase === "sleeping" || this.phase === "listening") return "slack";
    if (this.phase === "walking" || this.phase === "scanning" || this.phase === "checking") return "scan";
    const t = this.currentTarget;
    if (!t) return "scan";
    if (t.hasApproval) return "warn";
    if (t.connState === "error" || t.highLoad) return "danger";
    if (t.connState === "connected") return "ok";
    if (t.connState === "connecting") return "scan";
    return "muted";
  }

  private computeStatusText(): string {
    if (this.phase === "sleeping") return "摸鱼打盹中 · Zzz";
    if (this.phase === "listening") return "摸鱼听歌中 · ♪♫";
    const target = this.currentTarget;
    if (!target) return "巡查中…";
    if (this.phase === "checking") return `正在检测 · ${target.serverName}`;
    if (this.phase === "walking") {
      if (this.walkNextPhase === "sleeping") return "溜去打盹…";
      if (this.walkNextPhase === "listening") return "溜去听歌…";
      return `摇摆前往 · ${target.serverName}`;
    }
    if (this.phase === "scanning") return `手电扫描 · ${target.serverName}`;
    if (target.hasApproval) return `待审批 · ${target.serverName}`;
    if (target.connState === "error") return `连接异常 · ${target.serverName}`;
    if (target.highLoad) {
      return target.health?.load != null
        ? `负载 ${target.health.load}% · ${target.serverName}`
        : `高负载 · ${target.serverName}`;
    }
    if (target.connState === "connected") {
      return target.health?.load != null
        ? `正常 ${target.health.load}% · ${target.serverName}`
        : `在线正常 · ${target.serverName}`;
    }
    if (target.connState === "connecting") return `连接中 · ${target.serverName}`;
    return `未连接 · ${target.serverName}`;
  }

  private syncOutput() {
    if (this.mode !== "interactive" || (!this.currentTarget && !this.isSlacking() && this.phase !== "walking")) {
      this.state.visible = false;
      return;
    }
    this.state.visible = this.root.visible;
    this.state.phase = this.phase;
    this.state.tone = this.computeTone();
    this.state.serverId = this.isSlacking() ? null : (this.currentTarget?.serverId ?? null);
    this.state.rackKey = this.isSlacking() ? null : (this.currentTarget?.rackKey ?? null);
    this.state.serverName = this.isSlacking() ? "" : (this.currentTarget?.serverName ?? "");
    this.state.statusText = this.computeStatusText();
    this.state.worldHeadPos.copy(this.root.position);
    this.state.worldHeadPos.y += this.phase === "sleeping" ? 0.96 : 1.18;
  }

  /** 将右手手电筒精准对准目标刀片并附加柔和扫视摆动 */
  private aimFlashlightAtTarget(target: PelicanTarget, elapsed: number, reducedMotion: boolean, lerpAmt: number) {
    this.root.updateMatrixWorld(true);
    this.flashlightGroup.getWorldPosition(this.beamOriginWorld);
    const sweepY = reducedMotion ? 0 : Math.sin(elapsed * (this.phase === "checking" ? 4.4 : 2.3)) * 0.24;
    const sweepX = reducedMotion ? 0 : Math.cos(elapsed * (this.phase === "checking" ? 2.6 : 1.4)) * 0.42;
    this.tmpRight.crossVectors(WORLD_UP, target.frontNormal).normalize();
    this.tmpAimWorld.copy(target.frontWorldPos).addScaledVector(this.tmpRight, sweepX);
    this.tmpAimWorld.y += sweepY;

    // 转换到 rightWing 的局部坐标再计算四元数
    this.rightWing.getWorldQuaternion(this.tmpParentQuat).invert();
    this.tmpAimDir.subVectors(this.tmpAimWorld, this.beamOriginWorld);
    const worldDist = Math.max(0.8, this.tmpAimDir.length());
    this.tmpAimDir.normalize();
    this.tmpLocalTarget.copy(this.tmpAimDir).applyQuaternion(this.tmpParentQuat).normalize();
    this.tmpAimQuat.setFromUnitVectors(FORWARD_Z, this.tmpLocalTarget);
    this.flashlightGroup.quaternion.slerp(this.tmpAimQuat, lerpAmt);

    // 将世界距离换算成 root 局部缩放后的光束长度
    const localLen = MathUtils.clamp((worldDist / Math.max(0.1, this.root.scale.x)) - 0.35, 0.8, 6.0);
    this.flashlightAimLen = MathUtils.lerp(this.flashlightAimLen, localLen, lerpAmt);
    this.beamCone.scale.set(1, 1, this.flashlightAimLen);
    this.beamCore.scale.set(1, 1, this.flashlightAimLen);
    this.beamLight.position.set(0, 0, Math.min(this.flashlightAimLen * 0.85, 3.2));

    // 光斑紧贴刀片表面略微外偏 0.03 避免 Z-fighting
    this.beamSpot.position.copy(this.tmpAimWorld).addScaledVector(target.frontNormal, 0.035);
    this.beamSpot.quaternion.setFromUnitVectors(FORWARD_Z, target.frontNormal);
  }

  private updateSprites(sprites: Sprite[], active: boolean, elapsed: number, reducedMotion: boolean, isNotes: boolean) {
    for (let i = 0; i < sprites.length; i++) {
      const sp = sprites[i];
      const mat = sp.material as SpriteMaterial;
      if (!active) {
        sp.visible = false;
        mat.opacity = 0;
        continue;
      }
      sp.visible = true;
      const cycle = reducedMotion ? (i + 0.5) / 3 : ((elapsed * 0.52 + i * 0.33) % 1);
      const scale = isNotes ? 0.24 + cycle * 0.14 : 0.2 + cycle * 0.2;
      sp.scale.set(scale, scale, 1);
      const sideX = isNotes ? (i % 2 === 0 ? -0.46 : 0.46) + Math.sin(elapsed * 3.2 + i * 1.9) * 0.1 : 0.28 + cycle * 0.42;
      const baseY = isNotes ? 1.18 : 1.02;
      sp.position.set(sideX, baseY + cycle * 0.72, 0.08 + Math.sin(cycle * Math.PI) * 0.1);
      mat.opacity = Math.sin(cycle * Math.PI) * 0.92;
    }
  }

  /** 返回 true 表示鹈鹕位置或姿态改变，需刷新屏幕投影 */
  public update(dt: number, elapsed: number, reducedMotion: boolean): boolean {
    if (this.mode === "locked" || !this.root.visible) return false;
    const lerpAmt = reducedMotion ? 1 : 1 - Math.exp(-dt * 6.5);

    // ambient 模式：在前景地面悠闲绕行一摇一摆散步，不开手电筒、不显气泡
    if (this.mode === "ambient") {
      if (!reducedMotion) this.ambientAngle += dt * 0.35;
      const rx = 2.9;
      const rz = 0.85;
      this.tmpPos.set(
        NEXUS_POS.x + Math.cos(this.ambientAngle) * rx,
        0,
        NEXUS_POS.z + 0.9 + Math.sin(this.ambientAngle) * rz,
      );
      this.root.position.lerp(this.tmpPos, lerpAmt);
      this.tmpLook.set(
        NEXUS_POS.x + Math.cos(this.ambientAngle + 0.2) * rx,
        0,
        NEXUS_POS.z + 0.9 + Math.sin(this.ambientAngle + 0.2) * rz,
      );
      this.orientToward(this.tmpLook, lerpAmt);
      const waddle = reducedMotion ? 0 : Math.sin(elapsed * 6.4);
      this.bodyGroup.rotation.z = waddle * 0.15;
      this.bodyGroup.rotation.x = 0.04;
      this.bodyGroup.position.y = 0.34 + (reducedMotion ? 0 : Math.abs(waddle) * 0.04);
      this.leftLeg.rotation.x = waddle * 0.42;
      this.rightLeg.rotation.x = -waddle * 0.42;
      this.leftWing.rotation.z = -0.18 + Math.abs(waddle) * 0.12;
      this.rightWing.rotation.z = 0.18 - Math.abs(waddle) * 0.12;
      this.rightWing.rotation.x = 0.05;
      this.beamCone.visible = false;
      this.beamCore.visible = false;
      this.beamSpot.visible = false;
      this.beamLight.intensity = 0;
      this.headphoneGroup.visible = false;
      this.eyelidL.visible = false;
      this.eyelidR.visible = false;
      this.hideAtmosphereSprites();
      this.state.visible = false;
      return false;
    }

    this.phaseTimer += dt;
    let bodyY = 0.34;
    let bodyRoll = 0;
    let bodyPitch = 0;
    let leftLegX = 0;
    let rightLegX = 0;
    let leftWingZ = -0.16;
    let rightWingZ = 0.18;
    let rightWingX = 0.06;
    let headPitch = 0;
    let headRoll = 0;
    let headYaw = 0;
    let beamOpacity = 0;
    let beamLightInt = 0;
    let lidsClosed = false;
    let headphonesOn = false;
    let wakeLift = 0;

    if (this.wakeHopTimer > 0) {
      this.wakeHopTimer = Math.max(0, this.wakeHopTimer - dt);
      wakeLift = Math.sin((this.wakeHopTimer / 0.42) * Math.PI) * 0.28;
    }

    if (this.phase === "walking") {
      const rawT = Math.min(1, this.phaseTimer / this.walkDuration);
      const eased = rawT < 0.5 ? 2 * rawT * rawT : 1 - Math.pow(-2 * rawT + 2, 2) / 2;
      this.evalQuadBezier(eased, this.tmpPos);
      this.root.position.set(this.tmpPos.x, wakeLift, this.tmpPos.z);

      const nextT = Math.min(1, eased + 0.05);
      this.evalQuadBezier(nextT, this.tmpNext);
      this.orientToward(
        rawT > 0.85 && this.walkNextPhase === "scanning" && this.currentTarget
          ? this.currentTarget.frontWorldPos
          : this.tmpNext,
        lerpAmt,
      );

      // 标志性憨态一摇一摆企鹅/鹈鹕步态！
      const waddle = reducedMotion ? 0 : Math.sin(elapsed * 9.2);
      bodyRoll = waddle * 0.22;
      bodyPitch = 0.09 + (reducedMotion ? 0 : Math.abs(waddle) * 0.04);
      bodyY = 0.34 + (reducedMotion ? 0 : Math.abs(waddle) * 0.065);
      leftLegX = waddle * 0.58;
      rightLegX = -waddle * 0.58;
      leftWingZ = -0.26 - Math.max(0, -waddle) * 0.2;
      rightWingZ = 0.28 + Math.max(0, waddle) * 0.16;
      rightWingX = -0.35; // 走路时微抬手电筒晃悠
      beamOpacity = 0.09;
      beamLightInt = 0.45;
      this.flashlightGroup.quaternion.slerp(this.tmpPitchQuat.setFromAxisAngle(LOCAL_X, 0.22), lerpAmt);
      this.beamCone.scale.set(1, 1, 1.45);
      this.beamCore.scale.set(1, 1, 1.45);

      if (rawT >= 1) {
        this.phase = this.walkNextPhase;
        this.phaseTimer = 0;
      }
    } else if (this.phase === "sleeping") {
      // 偷懒打盹：一屁股坐在地上微微前趴呼吸起伏 + 闭眼 + 飘 Zzz
      this.root.position.y = wakeLift;
      const viewerLook = this.tmpLook.set(this.root.position.x * 0.6, 0, this.root.position.z + 4.5);
      this.orientToward(viewerLook, lerpAmt);
      const breathe = reducedMotion ? 0 : Math.sin(elapsed * 1.85);
      bodyY = 0.16 + breathe * 0.025;
      bodyPitch = 0.24 + breathe * 0.03;
      bodyRoll = 0.12;
      leftLegX = -1.18;
      rightLegX = -1.18;
      leftWingZ = -0.06;
      rightWingZ = 0.1;
      rightWingX = 0.35; // 手电筒斜放身旁熄灭
      headPitch = 0.32 + breathe * 0.04;
      headRoll = 0.22;
      lidsClosed = true;
      this.flashlightGroup.quaternion.slerp(this.tmpPitchQuat.setFromAxisAngle(LOCAL_X, 0.65), lerpAmt);

      if (this.phaseTimer >= 6.2 && !this.checkingServerId) {
        // 打完盹切听歌，或有告警/随机回岗继续巡查
        this.nextSlackKind = "listening";
        const next = this.pickNextTarget();
        if (next) {
          this.patrolsSinceBreak = 0;
          this.startWalkToTarget(next, "scanning");
        }
      }
    } else if (this.phase === "listening") {
      // 偷懒听歌：坐地戴发光耳机随节拍摇头晃脑、脚蹼打拍子、飘音符 ♪ ♫
      this.root.position.y = wakeLift;
      const viewerLook = this.tmpLook.set(this.root.position.x * 0.55, 0, this.root.position.z + 4.5);
      this.orientToward(viewerLook, lerpAmt);
      const beat = reducedMotion ? 0 : Math.sin(elapsed * 5.6);
      const bob = reducedMotion ? 0 : Math.abs(Math.sin(elapsed * 5.6));
      bodyY = 0.2 + bob * 0.045;
      bodyRoll = beat * 0.11;
      bodyPitch = -0.04 + bob * 0.04;
      leftLegX = -1.05 + beat * 0.18;
      rightLegX = -1.05 - beat * 0.18;
      leftWingZ = -0.3 + bob * 0.18;
      rightWingZ = 0.28 - bob * 0.14;
      rightWingX = 0.22;
      headRoll = -beat * 0.22;
      headYaw = beat * 0.18;
      headPitch = -0.06 + bob * 0.08;
      lidsClosed = true;
      headphonesOn = true;
      this.headphoneGlowMat.color.setHex(
        Math.sin(elapsed * 5.6) > 0 ? HEX_SCAN : HEX_SLACK,
      );
      this.flashlightGroup.quaternion.slerp(this.tmpPitchQuat.setFromAxisAngle(LOCAL_X, 0.55), lerpAmt);

      if (this.phaseTimer >= 6.4 && !this.checkingServerId) {
        this.nextSlackKind = "sleeping";
        const next = this.pickNextTarget();
        if (next) {
          this.patrolsSinceBreak = 0;
          this.startWalkToTarget(next, "scanning");
        }
      }
    } else if (this.currentTarget) {
      // 站立在机柜前：举起右翼手电筒精准扫视机架上的服务器
      const target = this.currentTarget;
      this.root.position.y = wakeLift;
      this.orientToward(target.frontWorldPos, lerpAmt);
      const idleSway = reducedMotion ? 0 : Math.sin(elapsed * 2.2);
      bodyY = 0.34 + (reducedMotion ? 0 : Math.sin(elapsed * 2.4) * 0.018);
      bodyRoll = idleSway * 0.035;
      leftWingZ = -0.14;
      rightWingZ = 0.24;
      rightWingX = -1.08; // 抬起右臂举手电筒！
      headPitch = -0.22 + (reducedMotion ? 0 : Math.sin(elapsed * 2.3) * 0.08);
      headYaw = reducedMotion ? 0 : Math.cos(elapsed * 1.4) * 0.12;

      if (this.phase === "scanning") {
        beamOpacity = 0.24;
        beamLightInt = 2.6;
        if (this.phaseTimer >= 2.8) {
          this.phase = "reporting";
          this.phaseTimer = 0;
        }
      } else if (this.phase === "checking") {
        beamOpacity = 0.32;
        beamLightInt = 3.4;
      } else {
        // reporting
        const isAlert = target.connState === "error" || target.highLoad || target.hasApproval;
        beamOpacity = isAlert ? 0.26 : 0.15;
        beamLightInt = isAlert ? 2.8 : 1.6;
        if (this.phaseTimer >= 2.0 && !this.checkingServerId) {
          this.patrolsSinceBreak++;
          // 无紧急告警且连续巡查了 2 台服务器 → 溜达到前景空地偷懒睡觉/听歌！
          if (this.patrolsSinceBreak >= 2 && !this.hasUrgentTarget()) {
            this.patrolsSinceBreak = 0;
            const kind = this.nextSlackKind;
            this.nextSlackKind = kind === "sleeping" ? "listening" : "sleeping";
            this.computeSlackSpot(this.pEnd);
            this.startWalkToPoint(this.pEnd, kind);
          } else {
            const next = this.pickNextTarget();
            if (next) this.startWalkToTarget(next, "scanning");
          }
        }
      }
      this.aimFlashlightAtTarget(target, elapsed, reducedMotion, lerpAmt);
    }

    // 应用姿态插值
    this.bodyGroup.position.y = MathUtils.lerp(this.bodyGroup.position.y, bodyY, lerpAmt);
    this.bodyGroup.rotation.z = MathUtils.lerp(this.bodyGroup.rotation.z, bodyRoll, lerpAmt);
    this.bodyGroup.rotation.x = MathUtils.lerp(this.bodyGroup.rotation.x, bodyPitch, lerpAmt);
    this.leftLeg.rotation.x = MathUtils.lerp(this.leftLeg.rotation.x, leftLegX, lerpAmt);
    this.rightLeg.rotation.x = MathUtils.lerp(this.rightLeg.rotation.x, rightLegX, lerpAmt);
    this.leftWing.rotation.z = MathUtils.lerp(this.leftWing.rotation.z, leftWingZ, lerpAmt);
    this.rightWing.rotation.z = MathUtils.lerp(this.rightWing.rotation.z, rightWingZ, lerpAmt);
    this.rightWing.rotation.x = MathUtils.lerp(this.rightWing.rotation.x, rightWingX, lerpAmt);

    this.tmpYawQuat.setFromAxisAngle(WORLD_UP, headYaw);
    this.tmpPitchQuat.setFromAxisAngle(LOCAL_X, headPitch);
    this.tmpAimQuat.setFromAxisAngle(FORWARD_Z, headRoll);
    this.tmpQuat.copy(this.tmpYawQuat).multiply(this.tmpPitchQuat).multiply(this.tmpAimQuat);
    this.headGroup.quaternion.slerp(this.tmpQuat, lerpAmt);

    // 围巾随动作轻摆
    if (!reducedMotion) {
      this.scarfTail1.rotation.x = 0.68 + Math.sin(elapsed * 5.2) * (this.phase === "walking" ? 0.22 : 0.06);
      this.scarfTail2.rotation.x = 0.76 + Math.cos(elapsed * 4.6) * (this.phase === "walking" ? 0.24 : 0.07);
    }

    this.eyelidL.visible = lidsClosed;
    this.eyelidR.visible = lidsClosed;
    this.headphoneGroup.visible = headphonesOn;

    // 偷懒精灵更新
    this.updateSprites(this.zzzSprites, this.phase === "sleeping", elapsed, reducedMotion, false);
    this.updateSprites(this.noteSprites, this.phase === "listening", elapsed, reducedMotion, true);

    // 手电筒光束颜色与强度
    const tone = this.computeTone();
    const hex = toneHex(tone);
    this.lensMat.color.setHex(beamOpacity > 0.02 ? hex : 0x455a75);
    this.lensMat.opacity = beamOpacity > 0.02 ? 0.96 : 0.45;
    this.beamConeMat.color.setHex(hex);
    this.beamSpotMat.color.setHex(hex);
    this.beamLight.color.setHex(hex);

    this.beamConeMat.opacity = MathUtils.lerp(this.beamConeMat.opacity, beamOpacity, lerpAmt);
    this.beamCoreMat.opacity = MathUtils.lerp(this.beamCoreMat.opacity, beamOpacity * 0.65, lerpAmt);
    this.beamLight.intensity = MathUtils.lerp(this.beamLight.intensity, beamLightInt, lerpAmt);
    const showBeam = this.beamConeMat.opacity > 0.02;
    this.beamCone.visible = showBeam;
    this.beamCore.visible = showBeam;
    const showSpot = showBeam && (this.phase === "scanning" || this.phase === "reporting" || this.phase === "checking");
    this.beamSpot.visible = showSpot;
    this.beamSpotMat.opacity = MathUtils.lerp(this.beamSpotMat.opacity, showSpot ? beamOpacity * 1.45 : 0, lerpAmt);

    this.syncOutput();
    return true;
  }

  public dispose() {
    this.scene.remove(this.root);
    this.scene.remove(this.beamSpot);
    for (const g of this.geos) g.dispose();
    for (const m of this.mats) m.dispose();
    for (const t of this.textures) t.dispose();
    this.geos = [];
    this.mats = [];
    this.textures = [];
  }
}
