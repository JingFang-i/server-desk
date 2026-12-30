import { invoke } from "@tauri-apps/api/core";

// ---------- 类型 ----------

export interface AuthPassword {
  type: "password";
  password: string;
}
export interface AuthKey {
  type: "key";
  privateKey: string;
  passphrase: string | null;
}
export type AuthMethod = AuthPassword | AuthKey;

export interface ServerConfig {
  id: string;
  name: string;
  host: string;
  port: number;
  username: string;
  authType: "password" | "key";
  group: string | null;
  tags: string[];
  notes: string | null;
  allowAi: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface SaveServerInput {
  id: string | null;
  name: string;
  host: string;
  port: number;
  username: string;
  auth: AuthMethod | null;
  expectedUpdatedAt: string | null;
  group: string | null;
  tags: string[];
  notes: string | null;
  allowAi: boolean;
}

export interface TestResult {
  ok: boolean;
  latencyMs: number | null;
  message: string;
}

export interface TestSshInput {
  host: string;
  port: number;
  username: string;
  auth: AuthMethod;
}

export interface VaultStatus {
  initialized: boolean;
  unlocked: boolean;
  autoLockMinutes: number;
  keychainAutoUnlock: boolean;
}

export type ConnStatus = "connected" | "disconnected" | "interrupted";

export interface ConnInfo {
  serverId: string;
  status: ConnStatus;
}

export type FloatMode = "tray" | "pet" | "classic";
export type FloatLayout = "home" | "scene" | "notice" | "review";

export interface FloatPreferences {
  mode: FloatMode;
  opacity: number;
  alwaysOnTop: boolean;
  autoCompact: boolean;
}

export interface ExecResult {
  status: import("./callOutcome").CallOutcome;
  stdout: string;
  stderr: string;
  exitCode: number | null;
  truncated: boolean;
  /** 读取输出超时：远端可能仍在执行，stdout 只是部分输出 */
  timedOut?: boolean;
}

export interface ApprovalReview {
  verdict: "pending" | "local" | "allow" | "review" | "deny" | "error";
  risk: "low" | "medium" | "high" | "critical" | null;
  reason: string;
  cached: boolean;
}

export interface PendingApproval {
  revision: number;
  /** 由后端判定，本次可新增长期授权的服务器数量。 */
  rememberCount?: number;
  requestId?: string | null;
  preview?: { targets: string[]; changes: string | null; truncated: boolean };
  id: string;
  serverId: string;
  serverName: string;
  command: string;
  /** 审批入队原因，与后续返回的模型意见独立。旧版无此字段。 */
  approvalReason?: string;
  /** AI 审查意见（R8.4）：审查未介入时为 null，不占位 */
  aiNote: ApprovalReview | null;
  createdAt: string;
  expiresAt: string;
}

/** 只有聚焦中的审批气泡能取到脱敏预览。意见变化后必须按新版重新确认。 */
export type PelicanApproval = Omit<PendingApproval, "requestId" | "serverId" | "createdAt">;

export interface CommandGrant {
  id: string;
  serverName: string;
  serverGroup: string;
  serverAddress: string;
  command: string;
  createdAt: string;
}

/** 列表拖拽结果的一行：服务器 id + 目标分组 + 组内顺序 */
export interface LayoutItem {
  id: string;
  /** null = 未分组（默认分组） */
  group: string | null;
  sortOrder: number;
}

/** 后端写入的审计动作（字面量）；未列出的值仍可透传（自定义/新增动作） */
export type AuditAction =
  | "mcp_exec_command"
  | "mcp_exec_batch"
  | "mcp_read_file"
  | "mcp_write_file"
  | "mcp_append_file"
  | "mcp_upload_file"
  | "mcp_download_file"
  | "mcp_restore_file"
  | "mcp_list_file_backups"
  | "mcp_list_files"
  | "mcp_tail_log"
  | "mcp_log_search"
  | "mcp_list_services"
  | "mcp_port_check"
  | "mcp_server_status"
  | "mcp_inspect_health"
  | "health_check"
  | "health_watch"
  | "health_diagnose"
  | "investigate"
  | "evidence"
  | "service_check"
  | "incident_update"
  | "topology_update"
  | "duty_update"
  | "recovery_plan"
  | "recovery_apply"
  | "recovery_verify"
  | "recovery_rollback"
  | "mcp_list_incidents"
  | "mcp_service_topology"
  | "mcp_call_finished"
  | "mcp_get_call_status"
  | "mcp_approval_requested"
  | "mcp_approval_granted"
  | "command_grant_save"
  | "command_grant_use"
  | "command_grant_revoke"
  | "ssh_exec"
  | "sftp_read"
  | "sftp_write"
  | "sftp_upload"
  | "sftp_download"
  | "save_server"
  | "delete_server"
  | "apply_server_layout"
  | "rename_server_group"
  | "backup_export"
  | "backup_restore"
  | "file_backup_restore"
  | "guard_set_rules"
  | "mcp_set_enabled"
  | "vault_unlock"
  | "vault_change_password"
  | "history_cleanup"
  | "rate_limited"
  | "ssh_test"
  | "ai_review"
  | "ai_review_save"
  | "ai_review_test"
  | "notify_permission"
  | "notify_test"
  | "float_window";

export interface AuditFilter {
  requestId?: string;
  serverId?: string;
  changesOnly?: boolean;
  startAt?: string;
  endAt?: string;
}

export interface HistoryScope extends AuditFilter {
  changesOnly: boolean;
  source?: string;
  session?: string;
  action?: string;
}

export interface HistoryPreview {
  throughId: number;
  count: number;
  changes: number;
  selectionHash: string;
}

export interface AuditPage {
  entries: AuditEntry[];
  total: number;
  page: number;
  pageSize: number;
}

export interface AuditEntry {
  id: number;
  ts: string;
  source: string;
  serverId: string | null;
  /** 写入时的服务器名称快照；老记录可能为空，需回退显示 serverId */
  serverName: string;
  action: AuditAction | (string & {});
  detail: string;
  outcome: string;
  session: string;
  requestId: string;
  /** 后端统一分类，兼容历史审计记录 */
  ok: boolean;
  resultStatus?: import("./callOutcome").CallOutcome | "pending" | "cancelled";
}

export interface FileBackupMeta {
  id: string;
  serverId: string;
  path: string;
  sizeBytes: number;
  ts: string;
  /** 内容是否用保险库密钥加密（旧备份为 false，读取时按明文处理） */
  encrypted?: boolean;
}

export interface GuardInfo {
  loadError: string | null;
  deny: string[];
  approval: string[];
  aiEnabled: boolean;
  whitelistMode: boolean;
  whitelist: string[];
  readonly: boolean;
  ratePerMin: number;
  strictGroups: string[];
}

export interface GuardRules {
  deny: string[];
  approval: string[];
  whitelistMode: boolean;
  whitelist: string[];
  readonly: boolean;
  ratePerMin: number;
  strictGroups: string[];
}

export interface McpInfo {
  port: number;
  token: string;
  sidecarPath: string;
  configJson: string;
}

// ---------- AI 智能审查（R8） ----------

export type ReviewProtocol = "openaicompat" | "anthropic";
export type ReviewFailurePolicy = "escalate" | "allow" | "block";
export type ReviewDenyMode = "escalate" | "reject";
export type ApprovalThreshold = "manual_all" | "low_risk_query" | "dangerous_only";

export interface ReviewConfig {
  enabled: boolean;
  baseUrl: string;
  model: string;
  protocol: ReviewProtocol;
  /** 单次审查请求总超时（毫秒） */
  timeoutMs: number;
  /** 送审文本（脱敏后）长度上限（字节） */
  maxInputBytes: number;
  /** 输出 token 预算（推理模型建议 ≥512） */
  maxTokens: number;
  /** 明确截断且未得到判定时，允许提高预算再试一次 */
  retryTruncated: boolean;
  failurePolicy: ReviewFailurePolicy;
  denyMode: ReviewDenyMode;
  /** 低风险只读查询被模型建议复核时仍需人工审批。旧配置默认开启。 */
  lowRiskManualApproval: boolean;
  /** 审批策略档位；旧配置缺失时由 lowRiskManualApproval 推导 */
  approvalThreshold?: ApprovalThreshold;
  reviewFiles: boolean;
  /** 是否把服务器分组/名称一并发给模型（D3：默认 false） */
  sendServerContext: boolean;
  cacheTtlSecs: number;
  promptVersion: string;
  /** 自定义系统提示词；留空 = 使用内置默认 */
  systemPrompt: string;
}

export interface ReviewInfo extends ReviewConfig {
  /** 最近 100 次实际发起的审批。旧版缺失，统计读取失败时为 null。 */
  approvalStats?: { total: number; reasons: { label: string; count: number }[] } | null;
  serviceFailures: number;
  breakerRemainingSecs: number;
  loadError: string | null;
  keyUnreadable: boolean;
  hasKey: boolean;
  /** sk-****abcd 形态掩码；明文 Key 永不出后端 */
  keyMask: string;
  /** 内置默认提示词：设置页展示与「恢复默认」用 */
  defaultSystemPrompt: string;
  /** 「仅高危转人工」模式的内置默认提示词 */
  dangerOnlySystemPrompt?: string;
}

export interface ReviewAttempts {
  /** 旧记录或未发出请求时为 0 */
  attempts: number;
  tokenBudget: number;
  budgetRetried: boolean;
}

export interface ReviewTestResult extends ReviewAttempts {
  staticVerdict: string;
  errorCode: string;
  ok: boolean;
  responseReceived: boolean;
  latencyMs: number;
  model: string;
  aiVerdict: string;
  finalVerdict: string;
  reason: string;
  error: string;
}

export interface ReviewEntry extends ReviewAttempts {
  id: number;
  ts: string;
  requestId?: string;
  tool: string;
  serverName: string;
  commandDigest: string;
  staticVerdict: string;
  /** allow | review | deny | error | skipped */
  aiVerdict: string;
  /** allow | approval | blocked */
  finalVerdict: string;
  risk: string;
  reason: string;
  /** 风险类别（destructive/credential/network/privilege/service/data/unknown） */
  categories: string[];
  model: string;
  latencyMs: number;
  tokensIn: number;
  tokensOut: number;
  cached: boolean;
  error: string;
}

export interface BackupSettings {
  enabled: boolean;
  keep: number;
  intervalHours: number;
  lastRun: string | null;
}

export interface BackupFileMeta {
  name: string;
  sizeBytes: number;
  createdAt: string;
}

export interface BackupInfo {
  settings: BackupSettings;
  files: BackupFileMeta[];
}

export interface ExportResult {
  count: number;
  path: string;
}

export interface RestoreResult {
  imported: number;
  mode: string;
}

export interface ListServersResult {
  servers: ServerConfig[];
  errors: string[];
}

// ---------- API ----------

export const api = {
  // 保险库
  vaultStatus: () => invoke<VaultStatus>("vault_status"),
  vaultSetup: (password: string) => invoke<string | null>("vault_setup", { password }),
  vaultUnlock: (password: string) => invoke<string | null>("vault_unlock", { password }),
  vaultChangePassword: (currentPassword: string, newPassword: string) =>
    invoke<void>("vault_change_password", { currentPassword, newPassword }),
  vaultLock: () => invoke<void>("vault_lock"),
  vaultSetSettings: (autoLockMinutes: number, keychainAutoUnlock: boolean) =>
    invoke<VaultStatus>("vault_set_settings", { autoLockMinutes, keychainAutoUnlock }),
  vaultReset: () => invoke<string>("vault_reset"),
  // 服务器资产
  listServers: () => invoke<ListServersResult>("list_servers"),
  saveServer: (input: SaveServerInput) => invoke<ServerConfig>("save_server", { input }),
  deleteServer: (id: string) => invoke<void>("delete_server", { id }),
  /** 拖拽排序 / 跨组移动：整表提交，后端一个事务落库 */
  applyServerLayout: (items: LayoutItem[]) =>
    invoke<void>("apply_server_layout", { items }),
  /** 重命名分组：批量改该组内所有服务器，返回受影响台数 */
  renameServerGroup: (from: string, to: string) =>
    invoke<number>("rename_server_group", { from, to }),
  // 连接测试
  testConnection: (host: string, port: number) =>
    invoke<TestResult>("test_connection", { host, port }),
  testSshParams: (input: TestSshInput) =>
    invoke<TestResult>("test_ssh_params", { input }),
  sshTest: (serverId: string, taskId?: string) => invoke<TestResult>("ssh_test", { serverId, taskId }),
  // SSH 连接池
  sshConnect: (serverId: string, taskId?: string) => invoke<void>("ssh_connect", { serverId, taskId }),
  /** 取消进行中的连接（握手未完成时）：返回是否确有连接被取消 */
  sshConnectCancel: (serverId: string) => invoke<boolean>("ssh_connect_cancel", { serverId }),
  sshDisconnect: (serverId: string, taskId?: string) => invoke<void>("ssh_disconnect", { serverId, taskId }),
  sshStatus: () => invoke<ConnInfo[]>("ssh_status"),
  sshExec: (serverId: string, command: string, timeoutSecs?: number, taskId?: string) =>
    invoke<ExecResult>("ssh_exec", { serverId, command, timeoutSecs, taskId }),
  sshResetHostkey: (serverId: string) => invoke<void>("ssh_reset_hostkey", { serverId }),
  // AI 安全管线 / 审批 / 审计 / MCP
  guardInfo: () => invoke<GuardInfo>("guard_info"),
  guardSetRules: (rules: GuardRules, scope?: "rules" | "policy" | "repair") =>
    invoke<GuardInfo>("guard_set_rules", { rules, scope }),
  mcpSetEnabled: (enabled: boolean) => invoke<GuardInfo>("mcp_set_enabled", { enabled }),
  approvalsPending: () => invoke<PendingApproval[]>("approvals_pending"),
  pelicanApprovals: () => invoke<PelicanApproval[]>("pelican_approvals"),
  pelicanDecide: (id: string, approve: boolean, revision: number, alwaysAllow = false) =>
    invoke<void>("pelican_decide", { id, approve, revision, ...(alwaysAllow && { alwaysAllow }) }),
  approvalDecide: (id: string, approve: boolean, revision: number, alwaysAllow = false) =>
    invoke<void>("approval_decide", { id, approve, revision, ...(alwaysAllow && { alwaysAllow }) }),
  commandGrants: () => invoke<CommandGrant[]>("command_grants"),
  revokeCommandGrant: (id: string) => invoke<void>("revoke_command_grant", { id }),
  auditList: (limit?: number, source?: string, session?: string, action?: string) =>
    invoke<AuditEntry[]>("audit_list", { limit, source, session, action }),
  auditPage: (page: number, pageSize: number, source?: string, session?: string, action?: string, filter: AuditFilter = {}) =>
    invoke<AuditPage>("audit_page", { page, pageSize, source, session, action, ...filter }),
  auditSessions: () => invoke<string[]>("audit_sessions"),
  historyPreview: (scope: HistoryScope) => invoke<HistoryPreview>("history_preview", { scope }),
  clearHistory: (scope: HistoryScope, expected: HistoryPreview) =>
    invoke<number>("clear_history", { scope, expected }),
  auditFailures: () => invoke<number>("audit_failures"),
  mcpInfo: () => invoke<McpInfo>("mcp_info"),
  // 托盘、桌宠和悬浮窗 ↔ 主窗口
  /** 打开主窗口（悬浮窗调用）；page 可指定落地页，如 "approvals" */
  showMainWindow: (page?: string) => invoke<void>("show_main_window", { page: page ?? null }),
  toggleFloatPanel: () => invoke<void>("toggle_float_panel"),
  floatPanelOpen: () => invoke<boolean>("float_panel_open"),
  floatLayout: (layout: FloatLayout, mode: FloatMode, panel: boolean) =>
    invoke<void>("float_layout", { layout, mode, panel }),
  floatPetNear: () => invoke<boolean>("float_pet_near"),
  dismissFloatPanel: () => invoke<void>("dismiss_float_panel"),
  /** 托盘仅接收状态代号和数量，不传服务器、命令或文件名。 */
  setPelicanStatus: (mood: string, count: number) =>
    invoke<void>("set_pelican_status", { mood, count }),
  floatParking: (mode: "auto" | "park" | "restore" | "compact" | "expand") => invoke<boolean>("float_parking", { mode }),
  /** 在悬浮窗上弹出原生右键菜单（选项通过 float-menu 事件回到前端） */
  floatContextMenu: () => invoke<void>("float_context_menu"),
  /** 鹈鹕显示开关的持久化状态（默认开启） */
  getFloatEnabled: () => invoke<boolean>("get_float_enabled"),
  getFloatPreferences: () => invoke<FloatPreferences>("get_float_preferences"),
  setFloatPreferences: (patch: Partial<FloatPreferences>) =>
    invoke<FloatPreferences>("set_float_preferences", { ...patch }),
  /** 开关鹈鹕并持久化，不改变用户已选的显示模式 */
  setFloatEnabled: (enabled: boolean) =>
    invoke<void>("set_float_enabled", { enabled }),
  // 审批提醒通道（声音 / 系统通知）
  getAlertChime: () => invoke<string | null>("get_alert_chime"),
  setAlertChime: (chime: string) => invoke<void>("set_alert_chime", { chime }),
  /** 试听与审批、重复提醒共用原生播放器和已保存的音色。 */
  playAlertSound: () => invoke<void>("play_alert_sound"),
  playPelicanSound: (sound: "bell" | "call") => invoke<void>("play_pelican_sound", { sound }),
  takeNotificationPage: () => invoke<"approvals" | "settings" | "tasks" | "servers" | "health" | null>("take_notification_page"),
  workbenchAttention: () => invoke<number>("workbench_attention"),
  /** 发送一条测试系统通知，返回投递说明；失败时抛出可直接展示的中文原因 */
  approvalNotificationTest: () => invoke<string>("approval_notification_test"),
  // AI 智能审查（R8）
  aiReviewInfo: () => invoke<ReviewInfo>("ai_review_info"),
  aiReviewSave: (config: ReviewConfig, apiKey?: string, clearKey = false,
    savedAction?: "disable" | "clearUnreadable", lowRiskAcknowledged = false,
    dangerOnlyAcknowledged = false) =>
    invoke<ReviewInfo>("ai_review_save", {
      config, apiKey: apiKey ?? null, clearKey, savedAction: savedAction ?? null,
      lowRiskAcknowledged, dangerOnlyAcknowledged,
    }),
  aiReviewTest: (config: ReviewConfig, apiKey?: string, clearKey = false, sample?: string) =>
    invoke<ReviewTestResult>("ai_review_test", { config, apiKey: apiKey ?? null, clearKey, sample: sample ?? null }),
  aiReviewRecent: (limit?: number) => invoke<ReviewEntry[]>("ai_review_recent", { limit }),
  aiReviewByRequest: (requestId: string) => invoke<ReviewEntry[]>("ai_review_by_request", { requestId }),
  // 备份与恢复
  backupInfo: () => invoke<BackupInfo>("backup_info"),
  backupExport: (path: string, password: string) =>
    invoke<ExportResult>("backup_export", { path, password }),
  backupRestore: (path: string, password: string, mode: string) =>
    invoke<RestoreResult>("backup_restore", { path, password, mode }),
  autoBackupNow: () => invoke<string>("auto_backup_now"),
  autoBackupSaveSettings: (enabled: boolean, keep: number, intervalHours: number) =>
    invoke<BackupInfo>("auto_backup_save_settings", { enabled, keep, intervalHours }),
  autoBackupRestore: (name: string, mode: string) =>
    invoke<RestoreResult>("auto_backup_restore", { name, mode }),
  autoBackupDelete: (name: string) => invoke<void>("auto_backup_delete", { name }),
  // 私钥文件导入
  readKeyFile: (path: string) => invoke<string>("read_key_file", { path }),
  // 变更记录
  fileBackupsList: (server?: string) =>
    invoke<FileBackupMeta[]>("file_backups_list", { server }),
  fileBackupRestore: (serverId: string, backupId: string) =>
    invoke<number>("file_backup_restore", { serverId, backupId }),
  // SFTP 文件传输（返回字节数）
  sftpCancel: (transferId: string) => invoke<boolean>("sftp_cancel", { transferId }),
  sftpUpload: (serverId: string, localPath: string, remotePath: string, transferId: string) =>
    invoke<number>("sftp_upload", { serverId, localPath, remotePath, transferId }),
  sftpDownload: (serverId: string, remotePath: string, savePath: string, transferId: string) =>
    invoke<number>("sftp_download", { serverId, remotePath, savePath, transferId }),
};
