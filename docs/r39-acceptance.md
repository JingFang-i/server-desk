# R39 验收记录 — 3D 机房空间 UI/UX 重构

## 目标与范围

依据用户提供的 3D 机房设计图（暗空透视地坪、物理机柜分组、抽拉式刀片服务器、中央 AI 核心中枢、3D 光纤脉冲与全悬浮磨砂玻璃 HUD），采用 **方案 A（Three.js WebGL 真实 3D 渲染 + Vue 3 悬浮 HUD + 自动降级）** 完成阶段 1→2→3 重构。

本次设计决策严格遵循 `ui-ux-pro-max` 技能规范（Dark OLED / Spatial UI / Three.js / Vue 3 / UX 优先级 1→10）。

## 核心改动

1. **依赖与共享空间状态层**
   - `apps/desktop/package.json`：引入 `three@0.188.0` 与 `@types/three`。
   - 新增 `apps/desktop/src/stores/spatial.ts`：统一管理 3D 舞台模式（`locked | interactive | ambient`）、连接/健康快照、选中/联动高亮服务器、筛选态、待审批状态与 WebGL 降级标志；回调钩子脱离响应式 Proxy。

2. **Three.js 3D 机房引擎与持久化舞台**
   - 新增 `apps/desktop/src/engine/serverRoomScene.ts`（纯 TS，脱离 Vue 响应式）：
     - 分组映射为错落弧形排布的立体金属机柜（单柜最多 6 台刀片，超出自动拆分），避开左侧胶囊导航与中央核心正后方圆域。
     - 服务器映射为 1U/2U 抽拉式金属刀片，含双侧滑轨、侧壁散热纹理、状态 LED、轮廓微光与 Z 轴平滑抽拉动效；高负载/连接异常刀片与光纤呈红色警示呼吸。
     - 中央 `AI 核心中枢` 保持标志性冰蓝多面体神经网格能量球与金属光纤接插件（待人工审批时切琥珀警戒态）。
     - 3D 贝塞尔光纤区分已连接（发光实线管）、高负载/异常（红光管）、未连接（暗色虚线）；活跃 MCP 任务通过预分配 `InstancedMesh` 发光粒子沿光纤双向穿梭。
     - 严格遵循 Three.js 性能与内存规范：`ResizeObserver`、`setAnimationLoop`、`visibilitychange` 后台停帧、单帧单次 `clock.getDelta()`、动态监听 `prefers-reduced-motion`、核心球遮挡保护、完整 `dispose()` 回收显存。
   - 新增 `apps/desktop/src/components/ServerRoomStage.vue`：
     - 挂载于 `App.vue` 根层，替代原 `SpaceField.vue`（已删除）。
     - 交互态以直接 DOM `transform: translate3d(...)` 驱动机柜分组铭牌、刀片正面面板（保留 `.tree-identity` 与真实物理拨动连接开关 `role="switch"`）与 `AI 核心中枢` 标签。
     - WebGL 初始化失败时自动置位 `webglFallback`，无缝回退至 `ServerOpticalGrid.vue` 2D 光学网格。

3. **全悬浮磨砂玻璃 HUD 壳层与跨页联动**
   - `apps/desktop/src/styles.css`：建立 R39 空间玻璃令牌，取消传统实心侧栏与顶栏底板；左侧导航为独立悬浮磨砂圆角胶囊 + 左下独立保险库卡片，底部为极细磨砂任务轨；使用单向 `@keyframes space-page-in` 轻量进场动画，避免 WebGL/KeepAlive 下页面过渡卡隐身。
   - `apps/desktop/src/App.vue`：挂载 `ServerRoomStage`，同步待审批计数与目标主机至空间总线，保留 `<KeepAlive include="ServersView,AuditView">` 缓存结构。
   - `apps/desktop/src/views/ServersView.vue`：默认进入 `room`（3D 机房）模式；顶部悬浮栏按 `+ 新增服务器` → 状态筛选胶囊 → `3D 机房 / 列表视图` → `刷新` 排列；右侧悬浮磨砂详情卡支持收起/展开并保留全部连接/执行/传输/编辑操作；完整保留 `tree` 列表视图及拖拽排序。
   - `apps/desktop/src/views/TasksView.vue` / `HealthView.vue` / `ApprovalsView.vue` / `LockGate.vue`：实现选中任务/待审批目标高亮联动背景 3D 机房刀片、巡检快照同步红光告警、锁屏磨砂面板统一。

## 安全红线核验

- **锁屏匿名隔离**：`unlocked === false` 时 `ServerRoomStage` 强制向引擎传递空分组 `[]`，DOM 中不渲染任何机柜铭牌、服务器名称或 IP。
- **不自动发起 SSH**：高负载红光告警仅读取 `healthApi.overview()` 本地缓存快照与实时事件，切页/打开页面不自动建立连接。
- **独立悬浮窗隔离**：`FloatApp.vue` 未被修改，保持 `html.is-float` 透明窗口机制且不挂载主窗口 3D 画布。
- **未触碰预存脏文件**：`notify/chime.rs`、`notify/linux/pulse.rs`、`FloatApp.vue`、`docs/r37-acceptance.md` 均未修改。

## 验证结果

- `python3 apps/desktop/scripts/check_vue_imports.py`：通过（51 个文件 OK）。
- `cd apps/desktop && pnpm build`：`vue-tsc --noEmit && vite build` 通过（0 报错）。
- `cargo check`（workspace 根目录）：通过。
- Playwright 全量 UI 回归 `apps/desktop/scripts/check_desktop_ui.mjs`：**50 / 50 项全部通过**，含新增的 `checkSpatialServerRoom3D`（WebGL 3D 模式、机柜铭牌、刀片抽拉 `.is-pulled`、连接开关与光纤实时计数、MCP 脉冲、900×600 无横向溢出、切页 `ambient` 模式与 `.tasks-page` 可见性、锁屏匿名隔离）。
- 实机截图核验（`1440×900` 主界面、`900×600` 窄窗、`任务中心` 联动界面、`锁屏` 匿名界面）：零 `pageerror`，修复了首轮发现的 `ServersView` TDZ 引用顺序报错、切页过渡 `opacity: 0` 问题以及后排刀片遮挡 `AI 核心中枢` 问题。

## 迭代补充（3D 刀片原生贴纸标签 + 点击机架正对聚焦）

- **3D 刀片原生高清机身标签**（`serverRoomScene.ts`）：每台刀片前挡板新增 `768×164` `CanvasTexture` 原生贴图（`anisotropy` 各向异性过滤），直接绘制拉丝底板、垂直状态 LED、加粗服务器名称、等宽 `IP:Port` 与内嵌物理拨动开关；随刀片 3D 透视与抽拉自然变换，由 WebGL Z-Buffer 完成真实遮挡；仅在状态/文案/悬停变化时重绘单张贴图，重建/销毁时逐一 `dispose()`。
- **精确透明无障碍热区与 UV 开关点击**：点击 3D 贴纸右侧开关区域（`u ∈ [0.76, 0.97], v ∈ [0.18, 0.82]`）直接切换 SSH 连接/断开，点击机身其余区域选中并聚焦对应机架；`ServerRoomStage.vue` 保留按 3D 贴纸四角精确投影尺寸对齐的完全透明热区（承载 `.tree-identity`、`role="switch"`、键盘方向键与读屏语义）。
- **点击机架镜头正对聚焦**：点击机架结构（立柱/顶盖/背板/层板）、机柜铭牌或机架上任意刀片，镜头沿机架正面法线端正对准（按机架高度与 FOV 自适应距离，右侧详情卡展开时自动向右避让）；视线被 `AI 核心中枢` 阻挡时核心自动淡出让路；底部浮现 `← 机架名 · 台数 → | 返回全景` 快捷条并支持 `Esc` 或点击空白地坪退回全景。
- **复验结果**：`check_vue_imports.py`（51 文件 OK）、`pnpm build`、`cargo check`、Playwright 50/50 回归测试（含机柜铭牌聚焦 → 返回全景、刀片点击自动聚焦断言）全部通过；实机截图 `server-room-3d-sticker-overview.png`、`server-room-3d-rack-focus.png`、`server-room-3d-rack-focus-2.png` 核验零遮挡、零重影、零报错。


## 迭代补充 2（聚焦机架独显置前，零遮挡）

- **单机架独显与置前展示**（`serverRoomScene.ts`）：在 `RackRuntime` 保存全景原位（`homePos` / `homeYaw`）。聚焦任一机架时，自动隐藏其他全部机架实体/铭牌/刀片热区、全部干扰光纤/接插件/脉冲粒子与中央 `AI 核心中枢`，同时将目标机架平滑移至舞台正中前方 `(0, 0, 1.35)` 且完全面向 `+Z`（并随右侧详情卡展开自动向右避让）；`pickAt` / `updateHover` 仅检测可见机架。
- **退回全景与全局搜索联动**：点击 `返回全景`、`Esc`、空白地坪或再次点击当前铭牌时，所有机架平滑回到原位且在归位后无缝恢复光纤、`AI 核心中枢` 与脉冲。`ServersView.vue` 的 `revealServer()` 在聚焦态通过全局搜索/保存定位到其他机架的服务器时，自动切换到对应机架（支持拆分柜 `#1/#2`）。
- **复验结果**：`check_vue_imports.py`（51 文件 OK）、`pnpm build`、`cargo check`、Playwright 50/50 回归测试（新增聚焦态仅 1 个可见 `.rack-plaque` 断言）全部通过；实机截图复核 `本地`、`边缘集群` 正面独显置前与 `返回全景` 完整恢复均零遮挡、零报错。


## 迭代补充 3（向心弧形紧凑并排机架阵列）

- **向心圆弧并排布局**（`serverRoomScene.ts`）：重构 `planRackSlots()` 为严格左右对称的向心圆弧并排阵列（统一弧长步距 `ARC_STEP = 2.58`，柜宽 `2.22` + 紧凑缝隙 `0.36`），所有机架均朝向前景圆心与用户视角。
- **前景 AI 核心与扇形低弧光纤**：`NEXUS_CENTER` 前移并收敛至 `(0, 1.02, 2.35)`；光纤改为从机柜底部前缘光缆槽（按柜内序号分散 `[-0.58, +0.58]`）贴地低弧扇形汇聚接入核心球，避免穿模且零遮挡任何刀片文字标签。
- **全景自适应构图**：`updateCameraGoal()` 根据实际弧跨度 `arcSpanWidth` 与视口宽高比自动计算全景距离（`9.0~18.0`）与右侧详情卡避让偏置，确保 1~6+ 台机架均完整居中落在左侧导航胶囊与右侧详情浮卡之间。
- **复验结果**：`check_vue_imports.py`（51 文件 OK）、`pnpm build`、`cargo check`、Playwright 50/50 回归测试全部通过；实机截图 `server-room-arc-3.png`、`server-room-arc-5.png`、`server-room-arc-focus.png` 核验弧形对称、间距紧凑、光纤整洁、单机架独显零遮挡。


## 迭代补充 4（服务器页默认收起详情 + 取消审批中心改由 AI 核心中枢光球弹出）

- **进入服务器页默认收起详情**：
  - `apps/desktop/src/stores/spatial.ts`：`inspectorOpen` 默认值改为 `false`，并新增 `approvalsPortalOpen`、`approvalsDismissed` 与 `nexusAnchor`（节流同步 3D 球心屏幕坐标，锁屏时全部清零重置）。
  - `apps/desktop/src/views/ServersView.vue`：移除 `watch(treeData)` 自动选中首台服务器的逻辑；仅在用户点击 3D 刀片、列表行、光学网格卡片或通过全局搜索/保存触发 `revealServer()` 时才展开右侧详情浮卡；初始态为完整居中 3D 弧形机房。
- **取消独立「审批中心」，审批窗直接从「AI 核心中枢」光球冒出**：
  - 删除 `apps/desktop/src/views/ApprovalsView.vue`；`apps/desktop/src/App.vue` 移除左侧导航与全局搜索中的「审批中心」入口，所有旧路由入口（`approvals` / `approval:<id>`、悬浮窗、系统通知、工作台、任务中心、底部任务轨）统一跳转至服务器页并打开光球审批浮窗；底部任务轨按钮改为「处理审批」。
  - `apps/desktop/src/engine/serverRoomScene.ts`：输出球心屏幕坐标 `coreX/coreY`，新增不可见球体命中网格 `nexusHitMesh` 支持悬停/点击光球；待审批时增强琥珀色呼吸频率与光晕尺度。
  - `apps/desktop/src/components/ServerRoomStage.vue`：将 `.nexus-plaque` 升级为可点击按钮（待审批时呈现呼吸光圈提示），列表/WebGL 降级模式通过 `<Teleport to="body">` 在底部居中停靠同名按钮，确保任何渲染模式下均可呼出审批与长期授权，且不被 `.workbench` 层叠上下文遮挡。
  - 新增 `apps/desktop/src/components/NexusApprovalPortal.vue`：完整迁移 `ApprovalsView.vue` 的全部安全机制（`useApprovalPause` 防连击、`revision` 过时拦截、预览截断保护、`总是允许` 二次确认、`CommandGrants` 长期授权弹窗、120s 倒计时与 ≤20s 紧急态、`Esc` 关闭、队列失败隐藏旧快照、锁屏清空）；实现基于光球坐标的弹性涌出动效、琥珀/冰青能量光锥及 `900×600`~`1440×900` 视口安全夹紧；已有快照时不再在浮窗内重复显示「正在读取审批…」占位。
  - `apps/desktop/src/components/ApprovalAlert.vue` 及 `TasksView.vue` / `ReceiptBoard.vue` / `RecoveryPreview.vue` / `PelicanApprovals.vue`：在已解锁的服务器页抑制重复右上角审批通知卡片，并统一更新「审批中心」旧文案。
- **复验与实拍结果**：
  - `check_vue_imports.py`（51 文件 OK）、`vue-tsc --noEmit && vite build`（0 报错）、`cargo check`（0 报错）全部通过。
  - Playwright `check_desktop_ui.mjs` 回归测试 **50 / 50 通过**（含 WebGL 3D 模式下默认不展开详情、左侧无「审批中心」、新审批从「AI 核心中枢」冒出、收起再点铭牌重开、长期授权并发撤销校验、锁屏不泄露服务器名和待审批命令）。
  - 实拍验收 `server-room-default-closed.png` 与 `server-room-nexus-approval.png`（1440×900 WebGL 3D 模式，零 `pageerror`）：默认态无右侧详情卡、无「审批中心」导航项、3 座机柜弧形居中对称；待审批到达时浮窗悬浮在完整露出的琥珀色「AI 核心中枢」光球正上方并由柔和能量光锥托起，无重复 loading 占位、无文字裁切遮挡。


## 迭代补充 5（3D 空间巡查鹈鹕与按需健康检测）

- **纯 TS 3D 巡查鹈鹕引擎**（新增 `apps/desktop/src/engine/patrolPelican.ts`）：
  - 立体建模还原品牌形象：奶油白饱满身躯与圆润双翼、橙金长喙与标志性下垂喉囊、珊瑚红围巾与飘带、小羽冠与双脚蹼，右眼装配冰青/翠绿/琥珀/警示红动态发光巡检目镜及精准收束的体积扫描光锥 + 激光扫线。
  - 智能巡查状态机（`gliding → scanning → reporting`，按需 `checking`）：异常/高负载/待审批/MCP 脉冲主机优先，其余按弧形机柜顺序往返；飞行时自动抬高贝塞尔弧线掠过「AI 核心中枢」上方避免穿模；全景态与聚焦态均采用 3/4 侧前方悬停，完整露出长喙与喉囊且不遮挡刀片名称、IP 与开关。
  - 遵循性能与安全规范：全部临时向量/四元数预分配（零每帧分配）、`dispose()` 释放全量几何体/材质、实时响应 `prefers-reduced-motion`；锁屏态完全隐藏并清空目标信息。
- **场景集成与交互**（`serverRoomScene.ts` / `spatial.ts` / `ServerRoomStage.vue` / `ServersView.vue`）：
  - 新增点击命中球 `hitMesh`：点击 3D 鹈鹕或头顶跟随气泡直接聚焦对应机架并展开该服务器详情。
  - 气泡内联「检测」按钮（仅对 `allowAi === true` 的主机显示）：**自动巡查绝不主动发起 SSH**，仅在用户显式点击「检测」时调用一次只读 `healthApi.check([serverId])`，检测期间鹈鹕锁定目标执行高能扫描，完成后自动刷新健康快照并播报结果。
  - 背景 `ambient` 态下鹈鹕在高空轻柔盘旋且不显示气泡与扫描光。
- **验证与实拍结果**：
  - `check_vue_imports.py`（51 文件 OK）、`vue-tsc --noEmit && vite build`（0 报错）、`cargo check`（0 报错）全部通过。
  - Playwright 实拍 `server-room-pelican-patrol.png` 与 `server-room-pelican-focus.png`（1440×900 WebGL 3D 模式，零 `pageerror`）：验证圆润羽翼造型、3/4 侧前方无遮挡悬停、扫描光锥精准覆盖「数据库-主」以及跟随气泡排版清晰。


## 迭代补充 6（地面摇摆巡查鹈鹕：手持手电筒 + 偷懒睡觉/听歌）

- **重构为地面立姿摇摆步态**（`apps/desktop/src/engine/patrolPelican.ts`）：
  - 双脚蹼踩地直立（`y = 0`，带贴地柔和投影圆盘），配备左右独立迈步腿部枢轴、胖乎乎奶油白肚皮、珊瑚红围巾与飘带、可闭合眼皮（打盹/听歌闭眼）与头戴式发光耳机（听歌时佩戴）。
  - 行走时沿纯水平贝塞尔曲线绕开中央 `AI 核心中枢`，呈现憨态一摇一摆企鹅/鹈鹕步态（左右大幅侧倾、交替迈腿、上下颠簸与羽翼平衡摆动）。
- **手持 3D 手电筒扫视机架**：
  - 右翼握持深蓝金属机身 + 银色扩口灯头的 3D 手电筒，停靠在机柜前时实时抬头举灯瞄准目标刀片并柔和扫视，投射体积光束锥与贴合刀片表面的光斑/点光；光束颜色随检测状态动态切换（暖白/冰青扫描、翠绿正常、琥珀待审、警示红异常）。
- **偷懒摸鱼双态与随时叫醒**（`patrolPelican.ts` / `serverRoomScene.ts` / `ServerRoomStage.vue`）：
  - 无紧急告警时每巡查完 2 台服务器，自动溜达到前景开阔空地（右侧 `x = 2.65, z = 1.25` / 左侧 `x = -1.95, z = 1.25`，完整露出坐姿与脚蹼且不遮挡侧栏、底栏、光球与机架文字），交替进入：
    - `sleeping`：坐地闭眼呼吸起伏、手电筒熄灭斜靠地上、头侧飘浮 3D `Zzz` 精灵，气泡显示「摸鱼打盹中 · Zzz | 叫醒」；
    - `listening`：坐地戴发光耳机随节拍摇头晃脑、脚蹼打拍子、耳侧飘浮 3D `♪ ♫` 精灵，气泡显示「摸鱼听歌中 · ♪♫ | 叫醒」。
  - 溜去摸鱼途中隐藏「检测」按钮；一旦出现告警/待审批/MCP 脉冲，或用户点击鹈鹕本身 / 点击「叫醒」 / 点击「检测」，鹈鹕立刻弹跳惊醒回岗继续巡查。
  - 所有新增几何体、材质与 `CanvasTexture`（`Z` / `♪` / `♫`）均登记并在 `dispose()` 中彻底释放；锁屏仍严格隐藏并清空状态；`prefers-reduced-motion` 下保持静态。
- **三态实拍验收**（1440×900 WebGL 3D 模式，零 `pageerror`）：
  - `server-room-pelican-ground-flashlight.png`：双脚踩地、手持手电筒精准照亮「本地服务器」刀片。
  - `server-room-pelican-ground-sleep.png`：右下前景开阔空地完整呈现闭眼坐地打盹、`Zzz` 精灵与「叫醒」按钮。
  - `server-room-pelican-ground-music.png`：左下前景开阔空地完整呈现发光头戴式耳机、微笑听歌、`♪ ♫` 精灵与「叫醒」按钮。
