# R40 Windows / Linux 跨平台兼容性与性能优化验收

## 一、Windows & Linux 兼容性核查与加固

### 已核查无风险项
- **路径与数据目录**：`crates/shared/src/lib.rs` 已按 `target_os` 分别使用 macOS、Windows (`APPDATA`/`USERPROFILE`) 与 Linux (`XDG_DATA_HOME`/`HOME`) 路径；`guard.rs::normalize_path_for_guard` 已统一将 `\` 转为 `/` 并小写化；`useServerTasks.ts::baseName` 同时按 `/` 与 `\` 分割。
- **单实例与权限**：`linux_instance.rs` 对数据目录加 `flock` 互斥（`0o600`）；Windows / Linux 均启用 `tauri-plugin-single-instance`；`ipc.rs::write_token` 在 Unix 强制收紧 `0o600`。
- **GUI 子系统与音频/通知**：
  - Windows release 启用 `windows_subsystem = "windows"` 并在 `win_stdio::redirect_to_nul()` 中重定向标准句柄避免 `println!/eprintln!` panic；通知走 WinRT Toast，提示音走 `winmm::PlaySoundW`（`SND_MEMORY | SND_NODEFAULT`）。
  - Linux 禁用 `WEBKIT_DISABLE_DMABUF_RENDERER` 避免国产系统/虚拟机黑屏；通知走 `notify-rust`（保留会话连接监听点击）；音频依次尝试 `paplay`、`pw-play`、`aplay` 与 `/proc/self/exe` PulseAudio 子进程。
  - `float/panel.rs`、`float/layout.rs`、`float/linux.rs` 已完整区分 Wayland（禁用跨应用绝对坐标与预分配最大透明画布）与 X11（无合成器时使用圆角底板 shape）。
- **Sidecar 发现与交叉检查**：`commands.rs::find_sidecar_in_dir` 区分 `.exe` 与目标三元组；`stage-sidecar.mjs` 支持 Windows `.exe` 与交叉编译跳过握手；`shared` 与 `serverdesk-mcp` 在 `x86_64-pc-windows-msvc` 与 `x86_64-unknown-linux-gnu` 下均零错误通过 `cargo check`。

### 本次新增兼容性加固
1. **Vite 编译目标跨平台对齐**（`apps/desktop/vite.config.ts`）：`build.target` 由单一 `"chrome105"` 调整为 `["chrome105", "safari14"]`，覆盖 Windows WebView2、macOS WKWebView 与 Linux Ubuntu 22.04 / Debian 12 `libwebkit2gtk-4.1`。
2. **SQLite 并发锁等待**（`apps/desktop/src-tauri/src/store.rs`）：新增 `PRAGMA busy_timeout=5000;`，降低 Windows NTFS / Linux 并发读写时触发 `SQLITE_BUSY` 的概率。
3. **3D 软件渲染识别与上下文丢失恢复**（`apps/desktop/src/engine/serverRoomScene.ts`、`apps/desktop/src/components/ServerRoomStage.vue`）：
   - 通过 `WEBGL_debug_renderer_info` / `RENDERER` 检测 SwiftShader、llvmpipe、softpipe、Microsoft Basic Render、Mesa Offscreen 等软件渲染器；软件渲染器自动关闭 MSAA、将 `pixelRatio` 降为 `1`、`maxAnisotropy` 降为 `1` 并启用 `lite` 档位。
   - Linux/X11 默认使用 `lite` 档位，同步在 `document.documentElement` 挂接 `is-lite-fx` 类以关闭大面积 `backdrop-filter` 模糊合成，防止 WebKitGTK 软件合成掉帧。
   - 监听 `webglcontextlost` / `webglcontextrestored`（Windows 休眠/RDP 重连/驱动重置及 Linux 挂起场景）：丢失后 2.5 秒未恢复自动降级为 2D 光学网格视图，恢复后自动切回 3D。
4. **Canvas 字体跨平台回退**（`serverRoomScene.ts`、`patrolPelican.ts`）：补齐 `"Segoe UI"`、`"Microsoft YaHei"`、`"Cascadia Mono"`、`"Noto Sans CJK SC"`、`"Noto Sans Symbols2"`、`"WenQuanYi Micro Hei"`、`"DejaVu Sans"` / `"DejaVu Sans Mono"`，避免 Windows/Linux 刀片标签与 `Zzz`/`♪♫` 符号缺失。
5. **Windows / Linux 窗口下拉菜单统一**（`main.rs`、`App.vue`、`WindowsAppMenu.vue`、`styles.css`）：
   - Linux 主窗口原生菜单由横向平铺改为收进单个 `ServerDesk` 下拉子菜单（保留 `Ctrl+U` / `Ctrl+L` / `Ctrl+Q`）。
   - Windows 保留右上角「菜单 ⌄」垂直下拉菜单，`isWindows` 兼容 `userAgent`，提升顶栏与菜单层叠上下文（`z-index: 20/30`），对齐深色玻璃胶囊样式并适配 `html.is-lite-fx`。

### 仍需真机回归的平台项（非本次代码问题）
- Windows：NSIS/MSI 安装包、SmartScreen、WinRT Toast 协议激活（`serverdesk-notify://`）、高 DPI 多屏（125%/150%/200%）缩放下托盘气泡定位与 `PlaySoundW` 音频输出、RDP 断连重连后 WebGL 恢复。
- Linux：Ubuntu 22.04 / Debian 12 / 国产桌面（deepin/UOS）在 Wayland 与 X11（含无合成器）下的透明桌宠穿透、托盘图标、WebKitGTK `libwebkit2gtk-4.1` 渲染及 `libpulse-simple.so.0` / `pw-play` 提示音。

## 二、性能优化与前后对比

| 优化项 | 文件 | 优化前 | 优化后 |
| --- | --- | --- | --- |
| 主入口 JS 拆包与 3D 懒加载 | `vite.config.ts`、`ServerRoomStage.vue` | `App.js` `1,040.18 kB`（gzip `278.66 kB`） | `App.js` **`404.93 kB`**（gzip `116.83 kB`，**−61.1%**）；`serverRoomScene.js` `66.32 kB`（懒加载）；`three.js` `571.30 kB`（独立 chunk）；`FloatApp.js` 零 Three.js 依赖 |
| 3D 时钟与帧率控制 | `serverRoomScene.ts` | `THREE.Clock`（控制台弃用警告）+ 无上限循环（120/144Hz 满帧）+ `reducedMotion` 仍空转 | `performance.now()`（零弃用警告）；`full` 交互上限 60 FPS、`lite` 上限 24 FPS、`ambient`/`locked` 上限 15 FPS；`reducedMotion` 下停循环按需渲染 |
| 像素比与几何开销 | `serverRoomScene.ts` | `pixelRatio <= 2`、`anisotropy <= 8`、光纤 `TubeGeometry(32, 6)` | `full` `pixelRatio <= 1.75` / `anisotropy <= 4`，`lite` `1 / 1`；光纤 `24×5`（泛光 `20×5`，顶点约减 35%） |
| 逐帧分配与 DOM 写放大 | `serverRoomScene.ts`、`ServerRoomStage.vue` | 每帧 `.clone()` / `new Vector3()`；每帧遍历更新所有机架/刀片 `style`；背景页仍更新巡查鹈鹕 | 预分配临时向量复用；仅 `staticChanged` 时重算机架/刀片投影；0.5px 量化 + 样式键值缓存去重；`ambient`/`locked` 隐藏并跳过鹈鹕计算 |
| 合成与光栅化开销 | `styles.css`、`NexusApprovalPortal.vue` | `.nexus-emerge-*` 使用 `filter: blur()` 过渡；降级态保留大面积 `backdrop-filter` | 移除过渡 `filter: blur()`；`html.is-lite-fx` 统一关闭大面积 `backdrop-filter` 并提升底色不透明度保障可读性 |
| 空闲轮询与重算风暴 | `ServersView.vue`、`TasksView.vue`、`NexusApprovalPortal.vue` | 隐藏窗口仍每 1.5s 轮询 SSH；每次无条件替换 `connMap` 与 `spatial.connMap` 触发 3D 快照刷新；无任务/无审批仍每秒刷新 `now` | `document.hidden` 跳过轮询；浅比较 `connMap`/`disconnectingIds` 无变化不写入；`TasksView` / `NexusApprovalPortal` 仅在有运行中任务 / 待审批项时更新 `now` |
| SQLite 写入与索引 | `store.rs` | 仅开启 `WAL` | 增加 `busy_timeout=5000`、`synchronous=NORMAL`、`temp_store=MEMORY`、`cache_size=-8000` 与 `idx_audit_source_ts(source, ts)` 复合索引 |

## 三、验证结果
- `python3 apps/desktop/scripts/check_vue_imports.py`：`vue imports OK`（51 个文件）
- `cd apps/desktop && ./node_modules/.bin/vue-tsc --noEmit && ./node_modules/.bin/vite build`：0 错误，拆包核验通过，`FloatApp` / `index` 未引用 `three` 或 `serverRoomScene`
- `cargo check`（宿主机）：0 错误、0 警告
- `cargo check -p shared -p serverdesk-mcp --target x86_64-pc-windows-msvc`：0 错误、0 警告
- `cargo check -p shared -p serverdesk-mcp --target x86_64-unknown-linux-gnu`：0 错误、0 警告
- `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`：`306 passed; 0 failed; 19 ignored`
- `apps/desktop/scripts/check_desktop_ui.mjs`：**50/50 全部通过**（1m28s，含 `3D 机房空间舞台（WebGL 3D 模式）` 全部断言）
- 说明：本轮改动未重新打包安装 `/Applications/ServerDesk.app`，待用户确认后统一打包。
