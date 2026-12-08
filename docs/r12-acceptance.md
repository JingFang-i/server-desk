# R12 验收：更新弹窗防重入、全局禁选文字与审查提示词开放自定义

> 本轮处理 3 个体验问题：2 个前端修复 + 1 个 R8 AI 审查增强。
> 安全管线（guard 判定、审批、脱敏、审计）零改动；「只收紧、永不放宽」不变式不受影响。

## 一、更新弹窗可重复点击「立即更新」

**症状**：弹窗点「立即更新并重启」开始下载后，按钮还能继续点，每次点击都会并发
启动一个新的 `downloadAndInstall` 进程。

**根因**（两处）：

- `onPositiveClick` 没有防重入守卫。naive-ui dialog 按钮 loading 并不保证拦住重复点击，
  `downloadAndInstall` 会被并发调用多次。
- `App.vue` 全局实例与 `SettingsView` 内嵌实例**各自**维护 `dialogOpen`，
  且都无条件监听菜单「检查更新」事件（`autoCheck=false` 只关了轮询，没关监听）——
  按一次菜单快捷键两个实例各弹各的窗，是"多个更新进程"的另一种来源。

**修复**（`UpdatePrompt.vue`）：

- 新增**模块级**共享状态 `updateUi { dialogOpen, installing }`，跨实例生效；
- `onPositiveClick` 入口判断 `updateUi.installing`，进行中直接忽略，绝不并发第二个下载；
  按钮经 `positiveButtonProps` 转 loading；失败时解锁允许重试，成功路径不复位（应用即将重启）；
- `checkUpdate` 发现任何实例的弹窗已开着即返回，不再叠开新窗；
- 菜单监听收归全局实例（`autoCheck=true`）独占。

## 二、界面文字默认禁止选中

**修复**（`styles.css`）：全局 `user-select: none`，杜绝点击/拖动时出现蓝色选区。

**保留可选中的内容区**（运维工具必须能复制）：

- 输入控件：`input / textarea / [contenteditable]`（含 naive-ui 所有输入类组件）；
- 内容标签：`pre / code`——日志输出、命令、MCP 配置 JSON、更新说明、AI 审查提示词编辑框；
- 悬浮窗历史记录的 `pre` 原有 `user-select: text`（FloatApp.vue）继续生效。

主窗口与悬浮窗共用 `main.ts + styles.css`，规则对两个窗口一致。

## 三、AI 智能审查系统提示词开放自定义（R8 增强）

**症状**：默认提示词的兜底条款「任何你无法确定是纯只读的命令 → review」
让小模型把绝大多数日常命令都判 review；而 `verdict::merge` 语义是"只收紧"，
AI 判 review + 静态 Allow → 转人工审批。结果几乎每条命令都要人工点一遍，
智能审查形同虚设。

**修复**（默认提示词升级 v2 → v3，`review/prompt.rs`）：

- **allow 清单化**：系统/状态查询、文件与日志读取、网络只读诊断三大类常见命令
  明确枚举，直接 allow；
- **review 收窄到真实副作用**：删掉「无法确定一律 review」条款；
- **拿不准的裁决方法**：按动词与对象归类（读类动词 → allow；写类动词 → review；
  执行外部内容/编码绕过 → 至少 review），并显式告知模型
  「把只读命令转给人工会让审查失去意义」；
- few-shot 示例从 5 条扩到 10 条，新增 ps/journalctl/curl GET/apt install/写 crontab 锚点；
- 注入防御与输出 schema 原样保留（`system_prompt_pins_injection_defense_and_schema` 测试继续通过）。

**自定义能力**：

- `ReviewConfig` 新增 `system_prompt` 字段（camelCase `systemPrompt`）：留空白 = 用内置默认；
  `normalized()` 去首尾空白并按 UTF-8 边界钳制到 20000 字节；
- `prompt::effective_prompt(cfg)` 决定实际送审的系统提示词（自定义优先，空白回落默认）；
- `ReviewInfo` 同时回传 `systemPrompt`（当前自定义）与 `defaultSystemPrompt`（内置默认），
  前端绝不接触 API Key（红线 1 不变）；
- **缓存 key 掺入生效提示词全文**（`cache::cache_key`）：默认提示词随代码升级时，
  即使存量配置的 `prompt_version` 还是 `v2` 也不会复用旧结论；自定义提示词变更同理
  （`set_config` 本身清空缓存，此处双保险）；
- 设置页「AI 智能审查」卡片新增「系统提示词（可自定义）」：所见即所用（加载时显示
  生效内容，无自定义则显示默认全文），支持编辑、「恢复默认」、脏状态提示；
  与默认一致或清空时保存空串，后续版本升级默认可自动跟随。

**安全边界**：提示词只影响 AI 的三态**建议**。本地静态硬拦截、审批流、凭据脱敏、
审计与「max(静态, AI)」合并逻辑全部不变——自定义提示词写得再宽松，
也放行不了静态层拦截的命令。

## 四、验证记录

- [x] `cargo check`（workspace 根目录）通过
- [x] `cargo test --workspace`：104 通过 0 失败（含新增 6 个测试：
  v3 提示词断言、effective_prompt 回落、system_prompt 钳制、存量配置兼容、缓存 key 新维度）
- [x] `pnpm build`（vue-tsc + vite）通过
- [x] `check_vue_imports.py` 通过
- [ ] **待用户实测**：更新弹窗在下载中反复点击只保留一个下载进程；
  设置页修改提示词保存后，「最近审查记录」的判定粒度变化；测试连接走通

## 五、追加：服务器名称 / IP 可选中与一键复制

全局禁选上线后，服务器名称与 IP 无法手动圈选复制。本轮在 `ServersView.vue` 补齐：

- **放行选中**：详情卡的服务器名称（`.detail-name`）与 IP:端口（`.addr-wrap code`）
  设 `user-select: text`，可手动圈选复制；端口仍在 IP 之后展示但不随一键复制带出。
- **一键复制 IP**：IP:端口 旁新增复制按钮（与名称复制按钮同款交互，
  成功后图标短暂变对勾）；`copyServerName` 泛化为 `copyServerField(server, "name" | "host")`。
- **服务器列表行内一键复制**：每台服务器行 hover 时淡出复制图标，点击即复制该服务器名称。
  行内按钮 `onPointerdown` 必须 `stopPropagation`——行级拖拽排序会 `setPointerCapture`
  到行元素，否则点击被重定向到行、按钮收不到 click；click 同样 stop，复制不改变选中。
  反馈走右上角 toast（详情卡按钮保留图标变对勾）。IP 复制在列表内走右键菜单。
- **右键菜单扩展**：服务器右键菜单在「编辑服务器信息」下新增「复制名称」「复制 IP 地址」，
  菜单处理改为按 key 分发的 `onServerMenuSelect`。
- **保留禁选的区域**：左侧服务器树不放行选中——该区域承载自绘拖拽排序手势
  （pointermove/边缘滚动），圈选与拖拽会互相干扰；树内复制走右键菜单。

## 六、验证记录（追加轮）

- [x] `vue-tsc --noEmit` 通过、`vite build` 通过
- [x] `check_vue_imports.py` 通过
- [ ] **待用户实测**：详情卡手动圈选名称/IP 复制；IP 旁按钮与右键菜单两种复制路径；
  确认服务器树拖拽排序不受影响

## 七、涉及文件

| 文件 | 改动 |
|------|------|
| `apps/desktop/src/components/UpdatePrompt.vue` | 模块级防重入状态、按钮 loading、菜单监听收归全局实例 |
| `apps/desktop/src/styles.css` | 全局 user-select:none + 输入/内容区放行 |
| `apps/desktop/src-tauri/src/review/prompt.rs` | 默认提示词 v3、effective_prompt()、测试 |
| `apps/desktop/src-tauri/src/review/config.rs` | system_prompt 字段、钳制、ReviewInfo 新字段、测试 |
| `apps/desktop/src-tauri/src/review/cache.rs` | 缓存 key 掺入生效提示词、测试 |
| `apps/desktop/src-tauri/src/review/mod.rs` | 送审改用 effective_prompt |
| `apps/desktop/src/api/index.ts` | ReviewConfig/ReviewInfo 类型补字段 |
| `apps/desktop/src/views/SettingsView.vue` | 提示词编辑区、恢复默认、保存逻辑 |
