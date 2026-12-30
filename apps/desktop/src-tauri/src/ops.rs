//! 统一命令执行管线：手动（user/manual）与 AI（mcp）共用。
//! AI 路径叠加：allow_ai 检查 → 泄露防护 → 黑名单拦截 → 人工审批 → 输出脱敏。
//! 所有路径写审计（detail 脱敏）。

use crate::approvals::{reason_label, ApprovalContext, ApprovalPreview, Reply};
use crate::store::grants::Target;
mod authorization;
use authorization::{authorize_command, CommandAccess};
use crate::tool_error::{ToolError, ToolResult};
use crate::guard::{Decision, Guard};
use crate::review::display_text;
use crate::ssh::PathBinding;
use crate::ssh::{ConnParams, ExecResult};
use crate::state::AppState;
use crate::store::ServerRow;
use crate::store::Store;
use crate::text::{truncate, APPROVAL_DETAIL_MAX, AUDIT_DETAIL_MAX, SERVER_NAME_MAX};
use shared::AuthMethod;
use std::sync::Arc;
use std::time::Duration;
use tauri::Emitter;

/// 连接所需的资产快照。版本同时覆盖连接参数、分组及加密凭据，兼容保留时间戳的导入。
pub struct LoadedServer {
    pub id: String,
    pub name: String,
    pub group: Option<String>,
    pub allow_ai: bool,
    params: ConnParams,
}

impl std::ops::Deref for LoadedServer {
    type Target = ConnParams;
    fn deref(&self) -> &Self::Target {
        &self.params
    }
}

pub(crate) fn asset_revision(row: &ServerRow) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    let fields = (
        &row.id,
        &row.name,
        &row.host,
        row.port,
        &row.username,
        &row.group_name,
        row.allow_ai,
        &row.created_at,
        &row.updated_at,
    );
    digest.update(serde_json::to_vec(&fields).expect("资产版本仅含字符串、数字和布尔值"));
    digest.update(&row.secret_blob);
    format!("{:x}", digest.finalize())
}

/// 解密并加载单台服务器配置（按 id 或精确名称解析）。
pub fn load_server_config(state: &AppState, id_or_name: &str) -> ToolResult<LoadedServer> {
    let dek = state.vault.dek().map_err(|e| ToolError::rejected(e.to_string()))?;
    let row = match state.store.get(id_or_name)? {
        Some(row) => row,
        None => state
            .store
            .find_by_name(id_or_name)?
            .ok_or_else(|| format!("找不到服务器「{id_or_name}」"))?,
    };
    decode_server(row, &dek)
}

fn decode_server(row: ServerRow, dek: &[u8; 32]) -> ToolResult<LoadedServer> {
    let revision = asset_revision(&row);
    let plain = zeroize::Zeroizing::new(crate::crypto::decrypt(dek, &row.secret_blob)?);
    let auth: AuthMethod = serde_json::from_slice(&plain).map_err(|_| "凭据数据损坏")?;
    Ok(LoadedServer {
        id: row.id,
        name: row.name,
        group: row.group_name,
        allow_ai: row.allow_ai,
        params: ConnParams {
            host: row.host,
            port: row.port,
            username: row.username,
            auth,
            revision,
            check: None,
            target: None,
        },
    })
}

pub fn conn_params(cfg: &LoadedServer) -> ConnParams {
    cfg.params.clone()
}

/// 巡检不按名称回退，凭据只从选定的资产快照解密。后台轮询不刷新空闲锁倒计时。
pub(crate) fn health_params(
    state: &AppState,
    row: ServerRow,
    watch_ticket: Option<String>,
) -> ToolResult<ConnParams> {
    let dek = state.vault.dek_for_display().map_err(|_| ToolError::rejected("保险库已锁定"))?;
    let cfg = decode_server(row, &dek)?;
    let params = guarded_params(state, &cfg, move |guard, store, id| {
        if crate::workbench::cancelled() {
            return Err(ToolError::rejected("工作台任务已取消"));
        }
        guard.check_health(store, id).map_err(ToolError::rejected)?;
        if let Some(ticket) = &watch_ticket {
            if !store.watch_active(id, ticket)? {
                return Err(ToolError::rejected("值守设置已变更"));
            }
        }
        Ok(())
    });
    params.check_access()?;
    Ok(params)
}

/// 绑定资产快照。回调由 SSH/SFTP 在建连及真正发送请求前调用，覆盖队列和握手等待。
fn guarded_params(
    state: &AppState,
    cfg: &LoadedServer,
    policy: impl Fn(&Guard, &Store, &str) -> ToolResult<()> + Send + Sync + 'static,
) -> ConnParams {
    let mut params = conn_params(cfg);
    let (store, vault, guard) = (
        state.store.clone(),
        state.vault.clone(),
        state.guard.clone(),
    );
    let (id, revision) = (cfg.id.clone(), cfg.revision.clone());
    params.check = Some(Arc::new(move || {
        verify_access(&guard, &store, &vault, &id, &revision)?;
        policy(&guard, &store, &id)
    }));
    params
}

fn verify_access(
    guard: &Guard,
    store: &Store,
    vault: &crate::vault::Vault,
    id: &str,
    revision: &str,
) -> ToolResult<()> {
    if let Some(error) = guard.access_error() {
        return Err(ToolError::rejected(error));
    }
    if !guard.ai_enabled() || !vault.is_unlocked() {
        return Err(ToolError::rejected("AI 接入已关闭或保险库已锁定"));
    }
    let current = store.get(id)?.ok_or_else(|| ToolError::rejected("服务器已移除，请重新提交"))?;
    if !current.allow_ai || asset_revision(&current) != revision {
        return Err(ToolError::rejected("服务器授权或配置已变化，请重新提交"));
    }
    Ok(())
}

fn enforce(decision: Decision, approved: bool) -> ToolResult<()> {
    match decision {
        Decision::Blocked(reason) => Err(ToolError::rejected(format!("已拦截：{reason}"))),
        Decision::NeedsApproval(_) if !approved => Err(ToolError::rejected("当前规则要求人工审批，请重新提交")),
        _ => Ok(()),
    }
}

fn enforce_group(guard: &Guard, store: &Store, id: &str, approved: bool) -> ToolResult<()> {
    if !approved && guard.server_requires_approval(store, id)? {
        return Err(ToolError::rejected("当前服务器分组要求审批，请重新提交"));
    }
    Ok(())
}

fn command_params(
    state: &Arc<AppState>,
    cfg: &LoadedServer,
    command: &str,
    access: &CommandAccess,
) -> ConnParams {
    let command = command.to_owned();
    let app = Arc::downgrade(state);
    let approved = access.once;
    let grant = access.grants.get(&cfg.id).cloned();
    let low_risk_generation = access.low_risk_generation;
    let danger_only_generation = access.danger_only_generation;
    guarded_params(state, cfg, move |guard, store, id| {
        if let Some(ticket) = &grant {
            let current = app.upgrade().ok_or_else(|| ToolError::rejected("应用已退出"))?;
            return ticket.check(&current, id, &command);
        }
        if let Some(generation) = danger_only_generation {
            if !app.upgrade().is_some_and(|app| app.reviewer.danger_only_authorized(generation)) {
                return Err(ToolError::rejected("仅高危转人工设置已变更，请重新提交"));
            }
            enforce_group(guard, store, id, false)?;
            if crate::guard::has_dangerous_shell_pattern(&command) {
                return Err(ToolError::rejected("命令包含危险或破坏性构造，已拒绝自动放行"));
            }
            return match guard.evaluate(&command) {
                Decision::Blocked(reason) => Err(ToolError::rejected(format!("已拦截：{reason}"))),
                Decision::NeedsApproval(reason)
                    if crate::guard::is_contextual_approval_reason(&reason) =>
                {
                    Ok(())
                }
                Decision::NeedsApproval(_) => {
                    Err(ToolError::rejected("当前规则要求人工审批，请重新提交"))
                }
                Decision::Allow => Ok(()),
            };
        }
        if let Some(generation) = low_risk_generation {
            if !app.upgrade().is_some_and(|app| app.reviewer.low_risk_authorized(generation)) {
                return Err(ToolError::rejected("低风险免审设置已变更，请重新提交"));
            }
        }
        enforce(guard.evaluate(&command), approved)?;
        enforce_group(guard, store, id, approved)
    })
}

tokio::task_local! {
    /// 当前 IPC 请求的 AI 会话 id。
    ///
    /// 之前是进程级单变量：一个请求等 SSH/审批时，另一个客户端可以把它覆盖掉，
    /// 完成记录就记到别人的会话上。改成 task-local 后按请求隔离；
    /// 批量执行里 spawn 的子任务用 [`with_session`] 显式继承。
    static AI_SESSION: String;
}

/// 在指定会话作用域内执行异步逻辑（IPC 请求入口 / 批量子任务）。
pub fn with_session<F>(session: String, fut: F) -> impl std::future::Future<Output = F::Output>
where
    F: std::future::Future,
{
    crate::review::inherit_display_scope(AI_SESSION.scope(session, fut))
}

/// 当前作用域的会话 id；不在作用域内（手动操作、后台任务）返回空串。
pub fn current_session() -> String {
    AI_SESSION.try_with(|s| s.clone()).unwrap_or_default()
}

pub fn audit(
    state: &AppState,
    source: &str,
    server_id: Option<&str>,
    action: &str,
    detail: &str,
    outcome: &str,
) {
    write_audit(state, source, server_id, None, action, detail, outcome);
}

/// 已知服务器名时的审计写入（例如刚删除服务器、批量操作等拿不到 id 的场景）。
pub fn audit_named(
    state: &AppState,
    source: &str,
    server_id: Option<&str>,
    server_name: &str,
    action: &str,
    detail: &str,
    outcome: &str,
) {
    write_audit(state, source, server_id, Some(server_name), action, detail, outcome);
}

/// 把审计里的服务器引用解析为「规范 id + 名称快照」。
/// 引用既可能是 id 也可能是名称（MCP 工具允许传名称）；解析不到时原样保留引用。
fn resolve_audit_server(
    store: &Store,
    server_ref: Option<&str>,
    server_name_hint: Option<&str>,
) -> (Option<String>, String) {
    let hint = server_name_hint.map(str::trim).unwrap_or_default();
    let Some(reference) = server_ref.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, hint.to_string());
    };
    let found = store
        .get(reference)
        .ok()
        .flatten()
        .or_else(|| store.find_by_name(reference).ok().flatten());
    match found {
        Some(row) => {
            let name = if hint.is_empty() { row.name } else { hint.to_string() };
            (Some(row.id), name)
        }
        None => (Some(reference.to_string()), hint.to_string()),
    }
}

/// 密钥不可读或旋转时动态文本会全部隐藏。审批请求和拒绝回执复用同一动作，
/// 此时只从固定分类重建原因或终态，避免把拒绝又统计成一次申请。
fn audit_outcome(action: &str, original: &str, sanitized: String) -> String {
    // 命中已知密钥或普通脱敏规则时一律保留其替换结果，不能恢复碰巧同名的标签。
    if action != shared::action::MCP_APPROVAL_REQUESTED || sanitized != crate::review::HIDDEN {
        return sanitized;
    }
    match original {
        "rejected" => "rejected".into(),
        "not_dispatched" => "not_dispatched".into(),
        _ if original.starts_with("batch:") => format!("batch:{}", reason_label(original, None)),
        _ => reason_label(original, None),
    }
}

fn write_audit(
    state: &AppState,
    source: &str,
    server_id: Option<&str>,
    server_name: Option<&str>,
    action: &str,
    detail: &str,
    outcome: &str,
) {
    let session = if source == "ai" {
        current_session()
    } else {
        String::new()
    };
    let sanitized = display_text(state, detail);
    let safe_outcome = audit_outcome(action, outcome, display_text(state, outcome));
    let outcome = truncate(&safe_outcome, AUDIT_DETAIL_MAX);
    let (resolved_id, resolved_name) = resolve_audit_server(&state.store, server_id, server_name);
    let detail = truncate(&sanitized, AUDIT_DETAIL_MAX);
    if state.store.insert_audit(
        &chrono::Utc::now().to_rfc3339(),
        &session,
        source,
        resolved_id.map(|id| display_text(state, &id)).as_deref(),
        &display_text(state, &resolved_name),
        action,
        &detail,
        &outcome,
    ).is_err() {
        note_audit_failure(state);
    }
}

/// 只广播累计次数，不把审计内容或数据库错误传到其他窗口。
pub(crate) fn note_audit_failure(state: &AppState) {
    let count = state.audit_failures.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    eprintln!("审计写入失败（累计 {count} 次）");
    let _ = state.handle.emit("audit-write-failed", count);
}

/// 登记一条待审批操作：入队 → 广播刷新事件 → 审批提醒（系统通知 + 声音）→ 返回等待端。
///
/// `summary` 在入队前统一**脱敏 + 限长**：审批卡、系统通知、应用内提醒、事件广播
/// 共用这一份摘要，保证任何一条外发路径都看不到明文凭据（AGENTS.md 红线 1）。
fn register_approval(
    state: &AppState,
    server_id: &str,
    server_name: &str,
    summary: &str,
    reason: &str,
    ai_note: Option<&crate::approvals::ApprovalReview>,
    mut preview: ApprovalPreview,
    mut remember_count: usize,
) -> (String, tokio::sync::oneshot::Receiver<Reply>) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let safe_command = display_text(state, summary.trim());
    if safe_command != summary { remember_count = 0; }
    preview.truncated |= safe_command.chars().count() > APPROVAL_DETAIL_MAX;
    if preview.targets.is_empty() {
        preview.targets.push(server_name.to_string());
    }
    for target in &mut preview.targets {
        let safe = display_text(state, target);
        if safe != *target { remember_count = 0; }
        preview.truncated |= safe.chars().count() > 300;
        *target = truncate(&safe, 300);
    }
    let safe_name = truncate(&display_text(state, server_name), SERVER_NAME_MAX);
    let pending = state.approvals.create_with_preview(
        server_id,
        &safe_name,
        &truncate(&safe_command, APPROVAL_DETAIL_MAX),
        Some(ApprovalContext { reason, ai_note, remember_count }),
        tx,
        preview,
    );
    let notification = pending.notification_summary();
    let _ = state.handle.emit("approvals-updated", ());
    // 通知事件只触发刷新；窗口按自己的权限读取审批详情。
    let _ = state.handle.emit("approval-requested", ());
    crate::notify::approval_requested(&state.handle, &notification);
    (pending.id, rx)
}

/// 静态审批立即入队，模型只负责补充意见，且继承原调用会话。
fn start_static_approval(
    state: &Arc<AppState>,
    tool: &'static str,
    command: &str,
    reason: &str,
    ctx: &crate::review::ReviewContext<'_>,
    server_id: Option<&str>,
    approval_label: &str,
    preview: &ApprovalPreview,
    remember_count: usize,
) -> tokio::sync::oneshot::Receiver<Reply> {
    let waiting = state.reviewer.config().enabled.then(|| crate::approvals::ApprovalReview {
        verdict: "pending",
        risk: None,
        reason: "模型意见就绪后会更新，当前可按静态规则处理审批".into(),
        cached: false,
    });
    let (id, rx) = register_approval(
        state, server_id.unwrap_or_default(), approval_label, command, reason, waiting.as_ref(), preview.clone(), remember_count,
    );
    if waiting.is_some() {
        let decision = Decision::NeedsApproval(reason.to_string());
        let state = Arc::clone(state);
        let command = command.to_string();
        let server_id = server_id.map(str::to_string);
        let group = ctx.group.map(str::to_string);
        let server_name = ctx.server_name.map(str::to_string);
        let target_ids = ctx.target_ids.to_vec();
        tauri::async_runtime::spawn(crate::ipc::with_call(crate::ipc::current_call(), with_session(current_session(), async move {
            let outcome = crate::review::review_and_merge(
                &state, tool, &command, decision,
                &crate::review::ReviewContext {
                    group: group.as_deref(), server_name: server_name.as_deref(), target_ids: &target_ids,
                },
                server_id.as_deref(),
            ).await;
            if state.approvals.set_ai_note(&id, outcome.ai_note) {
                let _ = state.handle.emit("approvals-updated", ());
            }
        })));
    }
    rx
}

/// 执行一条**应用固定模板**命令（观测五件套 / 状态探查）。
///
/// 与 [`run_command`] 的区别：命令不是 AI 自由输入的，参数只经 `sh_quote` 注入，
/// 因此只过泄露防护 / 硬黑名单 / 只读写入检查，不套用白名单与审批表。
/// 严格分组仍然生效（分组策略与命令来源无关）。
pub async fn run_fixed_template(
    state: &AppState,
    server_ref: &str,
    action: &str,
    command: &str,
    timeout_secs: u64,
) -> ToolResult<ExecResult> {
    let cfg = load_server_config(state, server_ref)?;
    run_template(state, &cfg, action, command, timeout_secs, None).await
}

pub(crate) async fn run_template(
    state: &AppState,
    cfg: &LoadedServer,
    action: &str,
    command: &str,
    timeout_secs: u64,
    file: Option<&PathBinding>,
) -> ToolResult<ExecResult> {
    ai_gate(state, cfg, action, command)?;
    enforce(state.guard.evaluate_fixed_template(command), false)?;
    let path_decision = file
        .map(|target| file_policy(&state.guard, target, false))
        .unwrap_or(Decision::Allow);
    let reason = read_approval_reason(state, cfg, path_decision)?;
    let approved = reason.is_some();
    crate::task_trace::emit(
        state,
        "static_guard",
        if approved { "warn" } else { "passed" },
        if approved { "模板需人工确认" } else { "固定模板校验通过" },
        reason.as_deref().unwrap_or("固定只读模板，跳过自由命令审批"),
        Some(serde_json::json!({ "action": action })),
    );
    if let Some(reason) = reason {
        request_approval(state, cfg, command, &reason, ApprovalPreview::default()).await?;
    }
    let text = command.to_owned();
    let target = file.cloned();
    let params = guarded_params(state, cfg, move |guard, store, id| {
        enforce(guard.evaluate_fixed_template(&text), approved)?;
        if let Some(file) = &target {
            enforce(file_policy(guard, file, false), approved)?;
        }
        enforce_group(guard, store, id, approved)
    });
    // Shell 与 SFTP 可能使用不同的根目录。路径观测在执行模板的同一 shell 里重新核对。
    let actual = if let Some(file) = file {
        let requested = crate::observe::sh_quote(&file.requested);
        let canonical = crate::observe::sh_quote(&file.canonical);
        format!(
            r#"test -e {requested} && p=$(realpath -- {requested} 2>/dev/null || readlink -f -- {requested}) && [ "$p" = {canonical} ] && ( {command} )"#
        )
    } else {
        command.to_owned()
    };
    let result = state
        .ssh
        .exec(
            &state.store,
            &cfg.id,
            &params,
            &actual,
            Duration::from_secs(timeout_secs.clamp(1, 300)),
        )
        .await;
    finish_command(state, cfg, action, "ai", command, result)
}

fn finish_command(
    state: &AppState,
    cfg: &LoadedServer,
    action: &str,
    source: &str,
    command: &str,
    result: ToolResult<ExecResult>,
) -> ToolResult<ExecResult> {
    match result {
        Ok(mut output) => {
            audit(state, source, Some(&cfg.id), action, command, output.status);
            if source == "ai" {
                output.stdout = display_text(state, &output.stdout);
                output.stderr = display_text(state, &output.stderr);
            }
            Ok(output)
        }
        Err(error) => {
            audit(
                state,
                source,
                Some(&cfg.id),
                action,
                command,
                error.status(false),
            );
            Err(error)
        }
    }
}

fn command_policy(state: &AppState, command: &str, server_id: &str) -> Result<Decision, String> {
    Ok(match state.guard.evaluate(command) {
        Decision::Allow if state.guard.server_requires_approval(&state.store, server_id)? => {
            Decision::NeedsApproval("严格分组要求人工审批".into())
        }
        decision => decision,
    })
}

/// 执行一条命令。source: "manual"（用户）或 "ai"（MCP 管线）。
pub async fn run_command(
    state: &Arc<AppState>,
    server_ref: &str,
    command: &str,
    timeout_secs: u64,
    source: &str,
) -> ToolResult<ExecResult> {
    let command = command.trim().to_string();
    if command.is_empty() {
        return Err("命令不能为空".into());
    }
    let cfg = load_server_config(state, server_ref)?;
    let mut params = conn_params(&cfg);
    let timeout = Duration::from_secs(timeout_secs.clamp(1, 300));

    // ---- AI 专属安全管线 ----
    if source == "ai" {
        ai_gate(state, &cfg, shared::action::MCP_EXEC_COMMAND, &command)?;
        let decision = command_policy(state, &command, &cfg.id)?;
        // R8.2/R8.4：AI 审查层——只能收紧判定（静态 Blocked 不送审）；ai_note 附到审批卡
        let preview = ApprovalPreview {
            targets: vec![command_target(&cfg.name, cfg.group.as_deref(), &cfg.username, &cfg.host, cfg.port)],
            ..Default::default()
        };
        let targets = [Target { id: cfg.id.clone(), revision: cfg.revision.clone() }];
        let access = authorize_command(
            state, shared::action::MCP_EXEC_COMMAND, &command, decision,
            &crate::review::ReviewContext {
                group: cfg.group.as_deref(),
                server_name: Some(&cfg.name),
                target_ids: std::slice::from_ref(&cfg.id),
            },
            Some(&cfg.id), &cfg.name, preview, &targets,
        ).await?;
        params = command_params(state, &cfg, &command, &access);
    }

    if source == "ai" {
        crate::task_trace::emit(
            state,
            "execute",
            "running",
            "远端执行中",
            &format!("正在目标「{}」执行命令", cfg.name),
            Some(serde_json::json!({ "server": cfg.name })),
        );
    }
    let result = state
        .ssh
        .exec(&state.store, &cfg.id, &params, &command, timeout)
        .await;
    if source == "ai" {
        match &result {
            Ok(out) => {
                let (st, title) = if out.timed_out {
                    ("warn", "执行超时")
                } else if out.status == shared::CommandOutcome::Succeeded.as_str() {
                    ("passed", "执行完成")
                } else {
                    ("failed", "执行未成功")
                };
                crate::task_trace::emit(
                    state,
                    "execute",
                    st,
                    title,
                    &format!("{} · 退出码 {}", out.status, out.exit_code.map_or("未知".into(), |c| c.to_string())),
                    Some(serde_json::json!({
                        "status": out.status,
                        "exitCode": out.exit_code,
                        "timedOut": out.timed_out,
                    })),
                );
            }
            Err(err) => {
                crate::task_trace::emit(
                    state,
                    "execute",
                    "failed",
                    "执行失败",
                    err.message(),
                    Some(serde_json::json!({ "status": err.status(false) })),
                );
            }
        }
    }
    let action = if source == "ai" {
        shared::action::MCP_EXEC_COMMAND
    } else {
        "ssh_exec"
    };
    finish_command(state, &cfg, action, source, &command, result)
}

// ---------- SFTP：文件传输与远程文件读写 ----------

const AI_READ_FILE_CAP: u64 = 512 * 1024; // AI 读文件上限 512KB
const AI_WRITE_FILE_CAP: usize = 1024 * 1024; // AI 写文件上限 1MB
const UI_DOWNLOAD_CAP: u64 = 1024 * 1024 * 1024; // 界面下载上限 1GB

pub fn ai_gate(
    state: &AppState,
    cfg: &LoadedServer,
    action: &str,
    detail: &str,
) -> ToolResult<()> {
    if let Some(error) = state.guard.access_error() {
        return Err(ToolError::rejected(error));
    }
    if !state.guard.ai_enabled() || !state.vault.is_unlocked() {
        return Err(ToolError::rejected("AI 接入已关闭或保险库已锁定"));
    }
    if !cfg.allow_ai {
        audit(state, "ai", Some(&cfg.id), action, detail, "blocked:not_allow_ai");
        return Err(ToolError::rejected(format!("服务器「{}」未开放 AI 操作（allowAi=false）", cfg.name)));
    }
    Ok(())
}

/// 只有有效的显式拒绝才产生 rejected。审批到期或等待端关闭均属于未下发。
async fn await_approval(rx: tokio::sync::oneshot::Receiver<Reply>) -> ToolResult<Reply> {
    let ttl = crate::approvals::APPROVAL_TTL;
    let budget = crate::ipc::remaining_budget().unwrap_or(ttl).min(ttl);
    match tokio::time::timeout(budget, rx).await {
        Ok(Ok(Reply::Once(false))) => Err(ToolError::rejected("用户已拒绝审批，操作未下发")),
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(_)) | Err(_) => Err("审批已过期或已取消，操作未下发".into()),
    }
}

/// 文件、服务恢复及固定模板请求单次审批，不接受长期授权。
/// `summary` 由 [`register_approval`] 统一脱敏；`kind` 写入审计 outcome 便于区分来源。
pub(crate) async fn request_approval(
    state: &AppState,
    cfg: &LoadedServer,
    summary: &str,
    kind: &str,
    preview: ApprovalPreview,
) -> ToolResult<()> {
    let (_, rx) = register_approval(state, &cfg.id, &cfg.name, summary, kind, None, preview, 0);
    audit(
        state,
        "ai",
        Some(&cfg.id),
        shared::action::MCP_APPROVAL_REQUESTED,
        summary,
        kind,
    );
    crate::task_trace::emit(
        state,
        "approval",
        "running",
        "等待人工审批",
        kind,
        Some(serde_json::json!({ "reason": kind })),
    );
    let result = match await_approval(rx).await {
        Ok(Reply::Once(true)) => Ok(()),
        Ok(_) => Err(ToolError::rejected("该操作仅允许单次批准")),
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        audit(state, "ai", Some(&cfg.id), shared::action::MCP_APPROVAL_REQUESTED,
            summary, error.status(false));
        let rejected = error.status(false) == "rejected";
        crate::task_trace::emit(
            state,
            "approval",
            if rejected { "blocked" } else { "failed" },
            if rejected { "人工已拒绝" } else { "审批未通过" },
            error.message(),
            Some(serde_json::json!({ "status": error.status(false) })),
        );
        return Err(error);
    }
    audit(state, "ai", Some(&cfg.id), shared::action::MCP_APPROVAL_GRANTED, summary, "ok");
    crate::task_trace::emit(state, "approval", "passed", "人工已批准", "操作已获单次批准", None);
    Ok(())
}

/// 提交路径与真实路径均参与判断，任一路径的拦截或审批要求优先。
fn file_policy(guard: &Guard, target: &PathBinding, write: bool) -> Decision {
    if write && guard.is_readonly() {
        return Decision::Blocked("只读模式已开启".into());
    }
    let mut decision = Decision::Allow;
    for path in [&target.requested, &target.canonical] {
        match if write {
            guard.evaluate_write_path(path)
        } else {
            guard.evaluate_read_path(path)
        } {
            blocked @ Decision::Blocked(_) => return blocked,
            approval @ Decision::NeedsApproval(_) => decision = approval,
            Decision::Allow => {}
        }
    }
    decision
}

pub(crate) async fn resolve_target(
    state: &AppState,
    cfg: &LoadedServer,
    path: &str,
    write: bool,
) -> ToolResult<PathBinding> {
    let preflight = if write {
        state.guard.evaluate_write_path(path)
    } else {
        state.guard.evaluate_read_path(path)
    };
    enforce(preflight, true)?;
    let params = guarded_params(state, cfg, |_, _, _| Ok(()));
    let target = state
        .ssh
        .resolve_path(&state.store, &cfg.id, &params, path, write)
        .await?;
    enforce(file_policy(&state.guard, &target, write), true)?;
    Ok(target)
}

fn file_params(
    state: &AppState,
    cfg: &LoadedServer,
    target: &PathBinding,
    write: bool,
    approved: bool,
) -> ConnParams {
    let bound = target.clone();
    let mut params = guarded_params(state, cfg, move |guard, store, id| {
        enforce(file_policy(guard, &bound, write), approved)?;
        enforce_group(guard, store, id, approved)
    });
    params.target = Some(target.clone());
    params
}

/// 读取类操作只有敏感路径或严格分组会进入审批，保留实际触发原因。
fn read_approval_reason(
    state: &AppState,
    cfg: &LoadedServer,
    policy: Decision,
) -> ToolResult<Option<String>> {
    match policy {
        Decision::Blocked(reason) => Err(ToolError::rejected(format!("已拦截：{reason}"))),
        Decision::NeedsApproval(reason) => Ok(Some(reason_label(&reason, None))),
        Decision::Allow if state.guard.server_requires_approval(&state.store, &cfg.id)? => {
            Ok(Some("严格分组".into()))
        }
        Decision::Allow => Ok(None),
    }
}

async fn approved_read(
    state: &AppState,
    cfg: &LoadedServer,
    path: &str,
) -> ToolResult<(PathBinding, ConnParams)> {
    let target = resolve_target(state, cfg, path, false).await?;
    let reason = read_approval_reason(state, cfg, file_policy(&state.guard, &target, false))?;
    let approve = reason.is_some();
    if let Some(reason) = reason {
        request_approval(
            state,
            cfg,
            &format!("读取 {path} → {}", target.canonical),
            &reason,
            ApprovalPreview::default(),
        )
        .await?;
    }
    let p = file_params(state, cfg, &target, false, approve);
    Ok((target, p))
}

/// 比较脱敏后的完整文本，仅保留发生变化的连续区段。预算在脱敏以后生效。
fn changed_lines(old: &str, new: &str) -> (String, bool) {
    let head: usize = old
        .split_inclusive('\n')
        .zip(new.split_inclusive('\n'))
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum();
    let (old, new) = (&old[head..], &new[head..]);
    let tail: usize = old
        .split_inclusive('\n')
        .rev()
        .zip(new.split_inclusive('\n').rev())
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum();
    let mut text = String::new();
    let mut remaining = APPROVAL_DETAIL_MAX;
    for (sign, changed) in [
        ("-", &old[..old.len() - tail]),
        ("+", &new[..new.len() - tail]),
    ] {
        for line in changed.split_inclusive('\n') {
            let line = line.trim_end_matches('\n');
            let width = line.chars().count() + 3;
            if width > remaining {
                let fragment = format!("{sign} {}", truncate(line, remaining.saturating_sub(2)));
                text.push_str(&truncate(&fragment, remaining));
                return (text, true);
            }
            text.push_str(sign);
            text.push(' ');
            text.push_str(line);
            text.push('\n');
            remaining -= width;
        }
    }
    if text.is_empty() {
        return ("脱敏后内容一致".into(), false);
    }
    (text, false)
}

fn file_preview(
    state: &AppState,
    cfg: &LoadedServer,
    target: &PathBinding,
    old: Option<&[u8]>,
    new: Option<&[u8]>,
) -> ApprovalPreview {
    let (changes, truncated) = match (
        old.and_then(|s| std::str::from_utf8(s).ok()),
        new.and_then(|s| std::str::from_utf8(s).ok()),
    ) {
        (Some(a), Some(b)) if !a.contains('\0') && !b.contains('\0') => {
            changed_lines(&display_text(state, a), &display_text(state, b))
        }
        _ if target.file_type.is_some_and(|kind| !kind.is_file()) => (
            "仅显示文件信息（远端目标未确认为普通文件，已跳过内容预览）".into(),
            true,
        ),
        _ => (
            "仅显示文件信息（内容受保护、不可读、过大或为二进制）".into(),
            true,
        ),
    };
    ApprovalPreview {
        targets: vec![format!(
            "{} · {}:{} · {}",
            cfg.name, cfg.host, cfg.port, target.canonical
        )],
        changes: Some(changes),
        truncated,
    }
}

async fn approval_original(
    state: &AppState,
    cfg: &LoadedServer,
    target: &PathBinding,
) -> Option<Vec<u8>> {
    match target.file_type {
        None => return Some(Vec::new()),
        Some(kind) if !kind.is_file() => return None,
        _ => {}
    }
    if !matches!(file_policy(&state.guard, target, false), Decision::Allow) {
        return None;
    }
    let p = file_params(state, cfg, target, false, false);
    let (bytes, _, truncated) = state
        .ssh
        .sftp_read_file(
            &state.store,
            &cfg.id,
            &p,
            &target.canonical,
            AI_WRITE_FILE_CAP as u64,
        )
        .await
        .ok()?;
    (!truncated).then_some(bytes)
}

/// 写入、上传、回滚共享同一个前置条件。没有可展示的预览也必须备份。
async fn backup_before_overwrite(
    state: &AppState,
    cfg: &LoadedServer,
    write: &ConnParams,
    target: &PathBinding,
    shown: Option<&[u8]>,
    action: &str,
) -> ToolResult<String> {
    let Some(kind) = target.file_type else { return Ok(String::new()) };
    let result: ToolResult<String> = async {
        if !kind.is_file() {
            return Err(ToolError::rejected("只能备份并覆盖普通文件"));
        }
        // 审批摘要已说明要读取并备份原文件。读写两类规则都必须满足。
        write.check_access()?;
        let read = file_params(state, cfg, target, false, true);
        let current = state.ssh.sftp_read_backup(
            &state.store, &cfg.id, &read, &target.canonical, AI_WRITE_FILE_CAP as u64,
        ).await?;
        write.check_access()?;
        let dek = state.vault.dek().map_err(|e| ToolError::rejected(e.to_string()))?;
        save_verified_backup(&state.dir, &dek, &cfg.id, &target.canonical, &current, shown)
    }.await;
    if let Err(error) = &result {
        audit(state, "ai", Some(&cfg.id), action, &target.canonical, error.message());
    }
    result
}

fn save_verified_backup(
    dir: &std::path::Path,
    dek: &[u8; crate::crypto::KEY_LEN],
    server_id: &str,
    path: &str,
    current: &[u8],
    shown: Option<&[u8]>,
) -> ToolResult<String> {
    if shown.is_some_and(|shown| current != shown) {
        return Err(ToolError::rejected("文件内容自审批预览后已变化，请重新提交"));
    }
    let meta = crate::fbackups::save_encrypted(dir, dek, server_id, path, current)?;
    let (saved, restored) = crate::fbackups::load_encrypted(dir, dek, &meta.id)?;
    if !saved.encrypted || saved.server_id != server_id || saved.path != path || restored != current {
        return Err(ToolError::rejected("写前备份校验失败，已停止覆盖"));
    }
    Ok(format!(" backup={}", meta.id))
}

/// 读取远程文件（source = "manual" 或 "ai"）。
pub async fn remote_read_file(
    state: &AppState,
    server_ref: &str,
    path: &str,
    source: &str,
) -> ToolResult<(String, u64, bool)> {
    let cfg = load_server_config(state, server_ref)?;
    let action = if source == "ai" { shared::action::MCP_READ_FILE } else { "sftp_read" };
    let (path, params) = if source == "ai" {
        let (target, params) = approved_read(state, &cfg, path).await?;
        crate::task_trace::emit(
            state,
            "execute",
            "running",
            "读取远端文件",
            &format!("正在读取 {}", target.canonical),
            Some(serde_json::json!({ "server": cfg.name })),
        );
        (target.canonical, params)
    } else {
        (path.to_owned(), conn_params(&cfg))
    };
    let path = path.as_str();
    let res = state
        .ssh
        .sftp_read_file(
            &state.store,
            &cfg.id,
            &params,
            path,
            if source == "ai" {
                AI_READ_FILE_CAP
            } else {
                AI_READ_FILE_CAP * 4
            },
        )
        .await;
    match res {
        Ok((data, full, truncated)) => {
            let content = if source == "ai" {
                display_text(state, &String::from_utf8_lossy(&data))
            } else {
                String::from_utf8_lossy(&data).to_string()
            };
            audit(
                state,
                source,
                Some(&cfg.id),
                action,
                path,
                &format!("size={full} truncated={truncated}"),
            );
            Ok((content, full, truncated))
        }
        Err(e) => {
            audit(
                state,
                source,
                Some(&cfg.id),
                action,
                path,
                e.message(),
            );
            Err(e)
        }
    }
}

/// 写入远程文件（AI 需审批；手动直连）。
pub async fn remote_write_file(
    state: &AppState,
    server_ref: &str,
    path: &str,
    content: &str,
    source: &str,
) -> ToolResult<u64> {
    let cfg = load_server_config(state, server_ref)?;
    let action = if source == "ai" { shared::action::MCP_WRITE_FILE } else { "sftp_write" };
    if source == "ai" {
        ai_gate(state, &cfg, shared::action::MCP_WRITE_FILE, path)?;
    }
    if state.guard.is_readonly() {
        audit(state, source, Some(&cfg.id), action, path, "blocked:readonly");
        return Err(ToolError::rejected("只读模式已开启：AI 不得写入文件"));
    }
    if content.len() > AI_WRITE_FILE_CAP {
        return Err(format!("内容超过 {}MB 上限", AI_WRITE_FILE_CAP / 1024 / 1024).into());
    }
    let mut backup_note = String::new();
    let (path, params) = if source == "ai" {
        let target = resolve_target(state, &cfg, path, true).await?;
        let original = approval_original(state, &cfg, &target).await;
        let preview = file_preview(
            state,
            &cfg,
            &target,
            original.as_deref(),
            Some(content.as_bytes()),
        );
        let summary = format!(
            "写入文件 {path} → {}（{} 字节，覆盖前读取并加密备份原文件）",
            target.canonical,
            content.len()
        );
        request_approval(state, &cfg, &summary, "file_write", preview).await?;
        let params = file_params(state, &cfg, &target, true, true);
        backup_note = backup_before_overwrite(
            state, &cfg, &params, &target, original.as_deref(), shared::action::MCP_WRITE_FILE,
        ).await?;
        crate::task_trace::emit(
            state,
            "execute",
            "running",
            "写入远端文件",
            &format!("正在写入 {}", target.canonical),
            Some(serde_json::json!({ "server": cfg.name })),
        );
        (target.canonical, params)
    } else {
        (path.to_owned(), conn_params(&cfg))
    };
    let path = path.as_str();
    let res = state
        .ssh
        .sftp_write_file(&state.store, &cfg.id, &params, path, content.as_bytes())
        .await;
    match &res {
        Ok(n) => audit(
            state,
            source,
            Some(&cfg.id),
            action,
            path,
            &format!("bytes={n}{backup_note}"),
        ),
        Err(e) => audit(
            state,
            source,
            Some(&cfg.id),
            action,
            path,
            e.message(),
        ),
    }
    res
}

/// 界面：上传本地文件到远程。
pub async fn sftp_upload_manual(
    state: &AppState,
    server_ref: &str,
    local_path: &str,
    remote_path: &str,
    transfer: &crate::ssh::Transfer,
) -> Result<u64, String> {
    let cfg = load_server_config(state, server_ref)?;
    let res = state
        .ssh
        .sftp_upload(&state.store, &cfg.id, &conn_params(&cfg), local_path, remote_path, transfer)
        .await;
    match &res {
        Ok(n) => audit(
            state,
            "manual",
            Some(&cfg.id),
            "sftp_upload",
            &format!("{local_path} → {remote_path}"),
            &format!("bytes={n}"),
        ),
        Err(e) => audit(
            state,
            "manual",
            Some(&cfg.id),
            "sftp_upload",
            &format!("{local_path} → {remote_path}"),
            e.message(),
        ),
    }
    res.map_err(Into::into)
}

/// 界面：下载远程文件到本地。
pub async fn sftp_download_manual(
    state: &AppState,
    server_ref: &str,
    remote_path: &str,
    save_path: &str,
    transfer: &crate::ssh::Transfer,
) -> Result<u64, String> {
    let cfg = load_server_config(state, server_ref)?;
    let res = state
        .ssh
        .sftp_download(
            &state.store,
            &cfg.id,
            &conn_params(&cfg),
            remote_path,
            save_path,
            UI_DOWNLOAD_CAP,
            Some(transfer),
        )
        .await;
    match &res {
        Ok(n) => audit(
            state,
            "manual",
            Some(&cfg.id),
            "sftp_download",
            &format!("{remote_path} → {save_path}"),
            &format!("bytes={n}"),
        ),
        Err(e) => audit(
            state,
            "manual",
            Some(&cfg.id),
            "sftp_download",
            &format!("{remote_path} → {save_path}"),
            e.message(),
        ),
    }
    res.map_err(Into::into)
}

// ---------- R2：AI 文件能力（上传/下载/追加/回滚） ----------

/// 只接受能确认的本地路径；远端路径使用 SFTP 协议解析，避免误用宿主系统规则。
async fn local_source(path: &str) -> Result<std::path::PathBuf, String> {
    tokio::fs::canonicalize(path)
        .await
        .map_err(|_| "本地源文件不存在或无法解析".into())
}

/// AI 上传本地文件到服务器（本地与远端双重防护 + 审批）。
pub async fn ai_upload_file(
    state: &AppState,
    server_ref: &str,
    local_path: &str,
    remote_path: &str,
) -> ToolResult<u64> {
    let cfg = load_server_config(state, server_ref)?;
    ai_gate(state, &cfg, shared::action::MCP_UPLOAD_FILE, local_path)?;
    if state.guard.is_readonly() {
        audit(state, "ai", Some(&cfg.id), shared::action::MCP_UPLOAD_FILE, local_path, "blocked:readonly");
        return Err(ToolError::rejected("只读模式已开启：AI 不得上传文件"));
    }
    let local = local_source(local_path).await?;
    let canonical = local.to_str().ok_or("本地路径无法验证")?;
    let read_allowed = |path| state.guard.evaluate_read_path(path);
    enforce(read_allowed(local_path), true)?;
    enforce(read_allowed(canonical), true)?;
    let target = resolve_target(state, &cfg, remote_path, true).await?;
    let mut file = tokio::fs::File::open(&local)
        .await
        .map_err(|_| "无法打开本地源文件")?;
    let meta = file.metadata().await.map_err(|_| "无法确认本地文件大小")?;
    if !meta.is_file() || meta.len() > 512 * 1024 * 1024 {
        return Err("上传仅支持 512MB 以内的普通文件".into());
    }
    use tokio::io::AsyncReadExt;
    let mut data = Vec::new();
    let can_preview = meta.len() <= AI_WRITE_FILE_CAP as u64
        && [local_path, canonical]
            .iter()
            .all(|path| matches!(read_allowed(path), Decision::Allow));
    if can_preview {
        (&mut file)
            .take(AI_WRITE_FILE_CAP as u64 + 1)
            .read_to_end(&mut data)
            .await
            .map_err(|_| "读取本地文件失败")?;
        if data.len() as u64 != meta.len() {
            return Err(ToolError::rejected("本地文件已变化，请重新提交"));
        }
    }
    let old = if can_preview {
        approval_original(state, &cfg, &target).await
    } else {
        None
    };
    let preview = file_preview(
        state,
        &cfg,
        &target,
        old.as_deref(),
        can_preview.then_some(data.as_slice()),
    );
    let summary = format!(
        "上传本地文件 {canonical} → {}（{} 字节，覆盖前读取并加密备份原文件）",
        target.canonical,
        meta.len()
    );
    request_approval(state, &cfg, &summary, "file_upload", preview).await?;
    let params = file_params(state, &cfg, &target, true, true);
    params.check_access()?;
    if local_source(local_path).await? != local {
        return Err(ToolError::rejected("本地源路径已变化，请重新提交"));
    }
    enforce(read_allowed(local_path), true)?;
    enforce(read_allowed(canonical), true)?;
    if !can_preview {
        file.take(meta.len() + 1)
            .read_to_end(&mut data)
            .await
            .map_err(|_| "读取本地文件失败")?;
        if data.len() as u64 != meta.len() {
            return Err(ToolError::rejected("本地文件大小已变化，请重新提交"));
        }
    }
    let backup_note = backup_before_overwrite(
        state, &cfg, &params, &target, old.as_deref(), shared::action::MCP_UPLOAD_FILE,
    ).await?;
    let res = state
        .ssh
        .sftp_write_file(&state.store, &cfg.id, &params, &target.canonical, &data)
        .await;
    match &res {
        Ok(n) => audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_UPLOAD_FILE,
            &format!("{local_path} → {remote_path}"),
            &format!("bytes={n}{backup_note}"),
        ),
        Err(e) => audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_UPLOAD_FILE,
            &format!("{local_path} → {remote_path}"),
            e.message(),
        ),
    }
    res
}

/// AI 从服务器下载文件到应用受管目录（ai_downloads/），不允许写任意本地路径。
pub async fn ai_download_file(
    state: &AppState,
    server_ref: &str,
    remote_path: &str,
) -> ToolResult<String> {
    let cfg = load_server_config(state, server_ref)?;
    ai_gate(state, &cfg, shared::action::MCP_DOWNLOAD_FILE, remote_path)?;
    let (target, params) = approved_read(state, &cfg, remote_path).await?;
    let downloads = state.dir.join("ai_downloads");
    std::fs::create_dir_all(&downloads).map_err(|e| format!("创建下载目录失败: {e}"))?;
    let base = remote_path.rsplit('/').next().unwrap_or("download");
    let safe_base: String = base
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' })
        .collect();
    let id = uuid::Uuid::new_v4();
    let save_path = downloads.join(format!("{id}-{}", truncate(&safe_base, 120)));
    let res = state
        .ssh
        .sftp_download(
            &state.store,
            &cfg.id,
            &params,
            &target.canonical,
            &save_path.display().to_string(),
            100 * 1024 * 1024,
            None,
        )
        .await;
    match &res {
        Ok(n) => audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_DOWNLOAD_FILE,
            remote_path,
            &format!("bytes={n} → {}", save_path.display()),
        ),
        Err(e) => audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_DOWNLOAD_FILE,
            remote_path,
            e.message(),
        ),
    }
    res?;
    // 明文留存控制：下载目录里的旧文件到期即清理（配置文件里常带口令/令牌）
    cleanup_ai_downloads(&downloads, AI_DOWNLOAD_KEEP_DAYS);
    Ok(save_path.display().to_string())
}

/// 下载件明文留存天数：超过即清理，避免凭据随文件名长期躺在磁盘上。
const AI_DOWNLOAD_KEEP_DAYS: u64 = 7;

/// 启动时清理一次下载目录（与下载后的清理同策略）。
pub fn cleanup_downloads_on_startup(data_dir: &std::path::Path) {
    cleanup_ai_downloads(&data_dir.join("ai_downloads"), AI_DOWNLOAD_KEEP_DAYS);
}

/// 清理 `ai_downloads` 下超过保留期的文件；失败只记 stderr，不影响下载本身。
pub fn cleanup_ai_downloads(dir: &std::path::Path, keep_days: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let cutoff = std::time::SystemTime::now()
        - std::time::Duration::from_secs(keep_days.saturating_mul(24 * 60 * 60));
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let old = meta.modified().map(|m| m < cutoff).unwrap_or(false);
        if old {
            if let Err(e) = std::fs::remove_file(entry.path()) {
                eprintln!("清理旧下载件失败 {}: {e}", entry.path().display());
            }
        }
    }
}

/// AI 追加内容到远程已有文件（不存在则拒绝，新建用 write_file）。需审批。
pub async fn ai_append_file(
    state: &AppState,
    server_ref: &str,
    path: &str,
    content: &str,
) -> ToolResult<u64> {
    let cfg = load_server_config(state, server_ref)?;
    if state.guard.is_readonly() {
        audit(state, "ai", Some(&cfg.id), shared::action::MCP_APPEND_FILE, path, "blocked:readonly");
        return Err(ToolError::rejected("只读模式已开启：AI 不得追加文件"));
    }
    ai_gate(state, &cfg, shared::action::MCP_APPEND_FILE, path)?;
    if content.len() > 512 * 1024 {
        return Err("追加内容超过 512KB 上限".into());
    }
    let target = resolve_target(state, &cfg, path, true).await?;
    if target.file_type.is_none() {
        return Err("追加仅限已有文件".into());
    }
    let preview = file_preview(state, &cfg, &target, Some(b""), Some(content.as_bytes()));
    let summary = format!("追加内容到 {}（{} 字节）", target.canonical, content.len());
    request_approval(state, &cfg, &summary, "file_append", preview).await?;
    let params = file_params(state, &cfg, &target, true, true);
    let existing = state
        .ssh
        .sftp_last_byte(&state.store, &cfg.id, &params, &target.canonical)
        .await?;
    let mut payload = Vec::with_capacity(content.len() + 1);
    if existing.is_some_and(|byte| byte != b'\n') {
        payload.push(b'\n');
    }
    payload.extend_from_slice(content.as_bytes());
    let res = state
        .ssh
        .sftp_append_file(&state.store, &cfg.id, &params, &target.canonical, &payload)
        .await;
    match &res {
        Ok(n) => audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_APPEND_FILE,
            path,
            &format!("bytes={n}"),
        ),
        Err(e) => audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_APPEND_FILE,
            path,
            e.message(),
        ),
    }
    res
}

/// 回滚经过加密保存的远端文件版本，按当前写入规则审批。
pub async fn ai_restore_file(
    state: &AppState,
    server_ref: &str,
    backup_id: &str,
) -> ToolResult<u64> {
    let cfg = load_server_config(state, server_ref)?;
    if state.guard.is_readonly() {
        audit(state, "ai", Some(&cfg.id), shared::action::MCP_RESTORE_FILE, backup_id, "blocked:readonly");
        return Err(ToolError::rejected("只读模式已开启：AI 不得回滚文件"));
    }
    ai_gate(state, &cfg, shared::action::MCP_RESTORE_FILE, backup_id)?;
    let dek = state.vault.dek().map_err(|e| ToolError::rejected(e.to_string()))?;
    let (meta, content) =
        crate::fbackups::load_encrypted(&state.dir, &dek, backup_id).map_err(|e| e.to_string())?;
    if meta.server_id != cfg.id {
        return Err(ToolError::rejected("备份不属于该服务器"));
    }
    // 回滚等价于一次覆盖写：必须同样过禁写名单，否则可借旧备份覆盖
    // sshd_config / authorized_keys / .bashrc 等受保护路径。
    let target = resolve_target(state, &cfg, &meta.path, true).await?;
    let old = approval_original(state, &cfg, &target).await;
    let preview = file_preview(state, &cfg, &target, old.as_deref(), Some(&content));
    let summary = format!(
        "回滚文件 {} 至备份 {}（{} 字节，备份于 {}，覆盖前读取并加密备份原文件）",
        target.canonical, meta.id, meta.size, meta.ts
    );
    request_approval(state, &cfg, &summary, "file_restore", preview).await?;
    let params = file_params(state, &cfg, &target, true, true);
    let backup_note = backup_before_overwrite(
        state, &cfg, &params, &target, old.as_deref(), shared::action::MCP_RESTORE_FILE,
    ).await?;
    let res = state
        .ssh
        .sftp_write_file(&state.store, &cfg.id, &params, &target.canonical, &content)
        .await;
    match &res {
        Ok(n) => audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_RESTORE_FILE,
            &meta.path,
            &format!("source={} bytes={n}{backup_note}", meta.id),
        ),
        Err(e) => audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_RESTORE_FILE,
            &meta.path,
            e.message(),
        ),
    }
    res
}

// ---------- R3：多服务器批量执行 ----------

pub const BATCH_MAX: usize = 20;

/// 解析批量目标：group 或显式 servers 列表；去重、上限 20。
/// 返回 (服务器行列表, 未找到的引用名)。
pub fn resolve_batch_targets(
    store: &Store,
    servers: Option<&[String]>,
    group: Option<&str>,
) -> Result<(Vec<crate::store::ServerRow>, Vec<String>), String> {
    let mut rows: Vec<crate::store::ServerRow> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut missing: Vec<String> = Vec::new();
    if let Some(g) = group.map(|g| g.trim()).filter(|g| !g.is_empty()) {
        for r in store.list_by_group(g)? {
            if seen.insert(r.id.clone()) {
                rows.push(r);
            }
        }
    }
    if let Some(list) = servers {
        for t in list {
            let t = t.trim();
            if t.is_empty() || seen.contains(t) {
                continue;
            }
            let resolved = match store.get(t)? {
                Some(row) => Some(row),
                None => store.find_by_name(t)?,
            };
            match resolved {
                Some(r) => {
                    if seen.insert(r.id.clone()) {
                        rows.push(r);
                    }
                }
                None if seen.insert(t.to_string()) => missing.push(t.to_string()),
                None => {}
            }
        }
    }
    if rows.is_empty() && missing.is_empty() {
        return Err("批量目标为空：请提供 group 或 servers".into());
    }
    if rows.len() > BATCH_MAX {
        return Err(format!("批量目标超过上限 {BATCH_MAX} 台（当前 {} 台）", rows.len()));
    }
    Ok((rows, missing))
}

/// 同名资产可能连接同一主机的不同账号。确认前展示实际登录目标，通知仍只取服务器名。
fn command_target(name: &str, group: Option<&str>, username: &str, host: &str, port: u16) -> String {
    let group = group.filter(|value| !value.trim().is_empty()).unwrap_or("未分组");
    format!("{name} · {group} · {username}@{host}:{port}")
}

fn batch_preview(rows: &[ServerRow], missing: &[String]) -> ApprovalPreview {
    let mut targets: Vec<_> = rows
        .iter()
        .filter(|row| row.allow_ai)
        .chain(rows.iter().filter(|row| !row.allow_ai))
        .map(|r| {
            if r.allow_ai {
                command_target(&r.name, r.group_name.as_deref(), &r.username, &r.host, r.port)
            } else {
                format!("{} · {} · {}:{}（已排除：未授权）", r.name,
                    r.group_name.as_deref().unwrap_or("未分组"), r.host, r.port)
            }
        })
        .collect();
    targets.extend(
        missing
            .iter()
            .take(BATCH_MAX)
            .map(|m| format!("{m}（已排除：未找到）")),
    );
    ApprovalPreview {
        targets,
        changes: None,
        truncated: missing.len() > BATCH_MAX,
    }
}

/// 批量执行：命令经 guard 一次判定/一次审批；并发 5 路；每台独立 allow_ai、脱敏、审计。
pub async fn exec_batch(
    state: &Arc<AppState>,
    servers: Option<&[String]>,
    group: Option<&str>,
    command: &str,
    timeout_secs: u64,
) -> ToolResult<serde_json::Value> {
    let command = command.trim().to_string();
    if command.is_empty() {
        return Err("命令不能为空".into());
    }
    let (rows, missing) = resolve_batch_targets(&state.store, servers, group)?;
    let timeout = Duration::from_secs(timeout_secs.clamp(5, 120));
    let target_ids: Vec<_> = rows.iter().filter(|row| row.allow_ai).map(|row| row.id.clone()).collect();
    let eligible_count = target_ids.len();
    let batch_label = format!("批量 ×{eligible_count} 台");
    let preview = batch_preview(&rows, &missing);
    let mut access = CommandAccess::default();
    if eligible_count > 0 {

        // 命令安全判定一次（泄露防护/黑名单/审批）；严格分组目标存在则整批强制审批
        let mut decision = state.guard.evaluate(&command);
        if matches!(decision, Decision::Allow) {
            for row in rows.iter().filter(|row| row.allow_ai) {
                if state.guard.server_requires_approval(&state.store, &row.id)? {
                    decision = Decision::NeedsApproval("批量目标包含严格分组服务器：整批需人工审批".into());
                    break;
                }
            }
        }
        // R8.2/R8.4：AI 审查层——整批一条命令只审一次；目标规模仅在 send_server_context 开启时送出
        let targets: Vec<_> = rows.iter().filter(|row| row.allow_ai)
            .map(|row| Target { id: row.id.clone(), revision: asset_revision(row) })
            .collect();
        access = authorize_command(
            state, shared::action::MCP_EXEC_BATCH, &command, decision,
            &crate::review::ReviewContext {
                group: None, server_name: None, target_ids: &target_ids,
            },
            None, &batch_label, preview, &targets,
        ).await?;
    }

    // 并发执行（信号量限流 5）
    let sem = Arc::new(tokio::sync::Semaphore::new(5));
    let access = Arc::new(access);
    let batch_session = current_session();
    let call = crate::ipc::current_call();
    let total_targets = rows.len();
    let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    crate::task_trace::emit(
        state,
        "execute",
        "running",
        "批量执行中",
        &format!("0 / {total_targets} 台已完成"),
        Some(serde_json::json!({ "total": total_targets, "completed": 0 })),
    );
    let mut handles = Vec::new();
    for r in rows {
        let access = Arc::clone(&access);
        let st = state.clone();
        let sem = sem.clone();
        let completed = Arc::clone(&completed);
        let cmd = command.clone();
        handles.push(tokio::spawn(crate::ipc::with_call(call.clone(), with_session(batch_session.clone(), async move {
            // 真·并发上限：拿到许可才发起远程操作，并持有到该台服务器执行结束。
            let _permit = match sem.acquire_owned().await {
                Ok(p) => p,
                Err(e) => {
                    return serde_json::json!({
                        "serverId": r.id, "name": display_text(&st, &r.name), "host": display_text(&st, &r.host),
                        "ok": false, "status": "not_dispatched", "error": format!("并发许可获取失败: {e}"),
                    });
                }
            };
            let mut entry = serde_json::json!({
                "status": "not_dispatched",
                "serverId": r.id, "name": display_text(&st, &r.name), "host": display_text(&st, &r.host),
            });
            if !r.allow_ai {
                entry["status"] = serde_json::json!("rejected");
                entry["ok"] = serde_json::json!(false);
                entry["error"] = serde_json::json!("未开放 AI 操作（allowAi=false）");
                audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, "blocked:not_allow_ai");
                let done = completed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                crate::task_trace::emit(
                    &st, "execute", "running", "批量执行中",
                    &format!("{done} / {total_targets} 台已完成"),
                    Some(serde_json::json!({ "total": total_targets, "completed": done })),
                );
                return entry;
            }
            let cfg = match load_server_config(&st, &r.id) {
                Ok(cfg) if cfg.id == r.id && cfg.revision == asset_revision(&r) => cfg,
                wrong => {
                    let error = wrong.err().unwrap_or_else(|| ToolError::rejected("服务器配置已变化，请重新提交"));
                    entry["status"] = serde_json::json!(error.status(false));
                    entry["ok"] = serde_json::json!(false);
                    entry["error"] = serde_json::json!(display_text(&st, error.message()));
                    audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, error.status(false));
                    let done = completed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    crate::task_trace::emit(
                        &st, "execute", "running", "批量执行中",
                        &format!("{done} / {total_targets} 台已完成"),
                        Some(serde_json::json!({ "total": total_targets, "completed": done })),
                    );
                    return entry;
                }
            };
            let params = command_params(&st, &cfg, &cmd, &access);
            let res = st.ssh.exec(&st.store, &r.id, &params, &cmd, timeout).await;
            match res {
                Ok(x) => {
                    let stdout = display_text(&st, &x.stdout);
                    let stderr = display_text(&st, &x.stderr);
                    let truncated = x.truncated || stdout.chars().count() > 4096 || stderr.chars().count() > 2048;
                    let out = truncate(&stdout, 4096);
                    let errout = truncate(&stderr, 2048);
                    audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, x.status);
                    // 读超时不等于执行成功：ok 为 false，但保留已收到的部分输出供排查
                    entry["status"] = serde_json::json!(x.status);
                    entry["ok"] = serde_json::json!(x.status == shared::CommandOutcome::Succeeded.as_str());
                    entry["timedOut"] = serde_json::json!(x.timed_out);
                    entry["exitCode"] = serde_json::json!(x.exit_code);
                    entry["stdout"] = serde_json::json!(out);
                    entry["stderr"] = serde_json::json!(errout);
                    entry["truncated"] = serde_json::json!(truncated);
                    if x.timed_out {
                        entry["error"] = serde_json::json!("读取输出超时：远端可能仍在执行，结果为部分输出");
                    }
                }
                Err(e) => {
                    entry["status"] = serde_json::json!(e.status(false));
                    audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, e.status(false));
                    entry["ok"] = serde_json::json!(false);
                    entry["error"] = serde_json::json!(truncate(&display_text(&st, e.message()), crate::text::ERROR_MAX));
                }
            }
            let done = completed.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            crate::task_trace::emit(
                &st, "execute", "running", "批量执行中",
                &format!("{done} / {total_targets} 台已完成"),
                Some(serde_json::json!({ "total": total_targets, "completed": done })),
            );
            entry
        }))));
    }

    let mut results = Vec::new();
    for h in handles {
        match h.await {
            Ok(v) => results.push(v),
            Err(e) => results.push(serde_json::json!({ "ok": false, "status": "unknown", "error": format!("任务异常: {e}") })),
        }
    }
    for m in &missing {
        results.push(serde_json::json!({ "ok": false, "status": "not_dispatched", "error": format!("找不到服务器「{}」", display_text(state, m)) }));
    }

    let ok_count = results.iter().filter(|r| r["ok"] == serde_json::json!(true)).count();
    let batch_status = if ok_count == results.len() {
        "passed"
    } else if ok_count > 0 {
        "warn"
    } else {
        "failed"
    };
    crate::task_trace::emit(
        state,
        "execute",
        batch_status,
        "批量执行完成",
        &format!("成功 {ok_count} / {} 台", results.len()),
        Some(serde_json::json!({ "total": results.len(), "completed": results.len(), "ok": ok_count })),
    );
    audit_named(
        state, "ai", None, &batch_label, shared::action::MCP_EXEC_BATCH, &command,
        &format!("done ok={ok_count}/{}", results.len()),
    );
    Ok(serde_json::json!({ "count": results.len(), "ok": ok_count, "results": results }))
}

#[cfg(test)]
mod overwrite_tests {
    use super::*;

    #[test]
    fn missing_preview_requires_backup_and_changed_preview_stops_write() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let key = [7; crate::crypto::KEY_LEN];
        let save = |shown| save_verified_backup(&dir, &key, "test", "/file", b"original", shown);
        assert!(save(Some(b"outdated")).is_err());
        assert!(!dir.exists());
        let note = save(None).unwrap();
        let id = note.strip_prefix(" backup=").unwrap();
        let (meta, data) = crate::fbackups::load_encrypted(&dir, &key, id).unwrap();
        assert!(meta.encrypted);
        assert_eq!(data, b"original");
        // 索引写入失败时，不允许跳过备份继续执行。
        std::fs::write(dir.join("file_backups/registry.json"), b"invalid").unwrap();
        assert!(save(None).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod r3_tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn hidden_approval_text_retains_only_safe_categories_and_terminal_states() {
        use shared::action::{MCP_APPROVAL_REQUESTED as ASK, MCP_EXEC_COMMAND};
        let hidden = crate::review::HIDDEN;
        for (original, label) in [
            ("审查密钥或认证异常", "审查密钥或认证异常"),
            ("batch:AI 审查建议人工确认：fixture-secret", "batch:AI 建议人工确认"),
            ("命中需审批规则「fixture-secret」", "静态规则 · 自定义"),
            ("fixture-secret", "其他审批"),
            ("rejected", "rejected"),
            ("not_dispatched", "not_dispatched"),
        ] {
            assert_eq!(audit_outcome(ASK, original, hidden.into()), label);
            assert_eq!(audit_outcome(MCP_EXEC_COMMAND, original, hidden.into()), hidden);
            assert_eq!(audit_outcome(ASK, original, "[REDACTED]".into()), "[REDACTED]");
        }
    }

    fn row(id: &str, name: &str, group: Option<&str>) -> crate::store::ServerRow {
        crate::store::ServerRow {
            id: id.into(), name: name.into(), host: "10.0.0.1".into(), port: 22,
            username: "root".into(), auth_type: "password".into(), secret_blob: vec![0u8; 8],
            group_name: group.map(String::from), tags: "[]".into(), notes: None,
            allow_ai: true, created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(), sort_order: 0,
        }
    }

    #[tokio::test]
    async fn policy_and_human_denials_are_distinct_from_unfinished_calls() {
        let policy = enforce(Decision::Blocked("安全策略".into()), false).unwrap_err();
        assert_eq!(policy.status(false), "rejected");
        assert_eq!(policy.status(true), "unknown");
        let (tx, rx) = tokio::sync::oneshot::channel();
        tx.send(Reply::Once(false)).unwrap();
        assert_eq!(await_approval(rx).await.unwrap_err().status(false), "rejected");
        let (tx, rx) = tokio::sync::oneshot::channel();
        drop(tx);
        assert_eq!(await_approval(rx).await.unwrap_err().status(false), "not_dispatched");
        let (tx, rx) = tokio::sync::oneshot::channel();
        tx.send(Reply::Once(true)).unwrap();
        assert!(await_approval(rx).await.is_ok());
        assert_eq!(ToolError::from("连接失败").status(false), "not_dispatched");
    }

    #[test]
    fn recheck_rejects_revocation_lock_and_same_timestamp_credential_change() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let guard = Guard::load(&store);
        let vault = crate::vault::Vault::unlocked_for_test([7; 32]);
        let mut server = row("one", "目标", Some("组一"));
        let revision = asset_revision(&server);
        store.insert(&server).unwrap();
        guard.set_ai_enabled(&store, true).unwrap();
        let check = || verify_access(&guard, &store, &vault, "one", &revision);
        check().unwrap();
        guard.set_ai_enabled(&store, false).unwrap();
        assert!(check().is_err());
        guard.set_ai_enabled(&store, true).unwrap();
        server.allow_ai = false;
        store.update(&server).unwrap();
        assert!(check().is_err());
        server.allow_ai = true;
        store.update(&server).unwrap();
        store.update_secret_blob("one", &[8; 8]).unwrap();
        assert!(check().is_err());
        store.update(&server).unwrap();
        check().unwrap();
        vault.lock();
        assert!(check().is_err());
    }

    #[test]
    fn batch_preview_distinguishes_groups_and_exclusions() {
        let one = row("one", "同名", Some("生产"));
        let mut two = row("two", "同名", Some("测试"));
        two.allow_ai = false;
        let preview = batch_preview(&[one, two], &["已移除".into()]);
        assert!(preview.targets[0].contains("生产"));
        assert!(preview.targets[0].contains("root@10.0.0.1:22"));
        assert!(preview.targets[1].contains("测试") && preview.targets[1].contains("已排除"));
        assert!(preview.targets[2].contains("未找到"));
    }

    #[test]
    fn diff_omits_unchanged_lines_and_marks_unicode_truncation() {
        assert_eq!(
            changed_lines("共同\n旧\n结尾\n", "共同\n新\n结尾\n"),
            ("- 旧\n+ 新\n".into(), false)
        );
        let (text, truncated) = changed_lines("", &"变".repeat(8 * APPROVAL_DETAIL_MAX));
        assert!(truncated && text.chars().count() <= APPROVAL_DETAIL_MAX);
    }

    #[test]
    fn batch_target_resolution() {
        let db = std::env::temp_dir().join(format!("sd-batch-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let store = Store::open(&db).expect("store");
        for (id, name, g) in [
            ("a", "srv-a", Some("prod")),
            ("b", "srv-b", Some("prod")),
            ("c", "srv-c", None),
        ] {
            store.insert(&row(id, name, g)).unwrap();
        }

        // 按分组
        let (rows, missing) = resolve_batch_targets(&store, None, Some("prod")).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(missing.is_empty());

        // 按显式列表（含一个不存在的）
        let (rows, missing) = resolve_batch_targets(&store, Some(&["a".into(), "srv-c".into(), "ghost".into()]), None).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(missing, vec!["ghost"]);

        // 去重
        let (rows, _) = resolve_batch_targets(&store, Some(&["a".into(), "a".into()]), None).unwrap();
        assert_eq!(rows.len(), 1);

        // 空目标
        assert!(resolve_batch_targets(&store, None, None).is_err());
        { let (rows, missing) = resolve_batch_targets(&store, Some(&["ghost".into()]), None).unwrap(); assert!(rows.is_empty() && missing == vec!["ghost"]); }

        // 上限 20
        for i in 0..25 {
            store.insert(&row(&format!("m{i}"), &format!("m{i}"), None)).unwrap();
        }
        let many: Vec<String> = (0..25).map(|i| format!("m{i}")).collect();
        assert!(resolve_batch_targets(&store, Some(&many), None).is_err());

        let _ = std::fs::remove_file(&db);
    }
}

#[cfg(test)]
mod r6_tests {
    use super::*;
    use crate::store::{ServerRow, Store};

    fn row(id: &str, name: &str) -> ServerRow {
        ServerRow {
            id: id.into(),
            name: name.into(),
            host: "10.0.0.1".into(),
            port: 22,
            username: "root".into(),
            auth_type: "password".into(),
            secret_blob: vec![0u8; 8],
            group_name: None,
            tags: "[]".into(),
            notes: None,
            allow_ai: true,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            sort_order: 0,
        }
    }

    #[test]
    fn audit_server_reference_resolves_to_id_and_name() {
        let db = std::env::temp_dir().join(format!("sd-audit-resolve-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let store = Store::open(&db).expect("store");
        store.insert(&row("id-a", "生产 A")).unwrap();
        store.insert(&row("id-b", "测试 B")).unwrap();

        // 按名称引用（MCP 工具允许传名称）→ 规范 id + 名称
        let (id, name) = resolve_audit_server(&store, Some("生产 A"), None);
        assert_eq!(id.as_deref(), Some("id-a"));
        assert_eq!(name, "生产 A");

        // 按 id 引用 → 回填名称
        let (id, name) = resolve_audit_server(&store, Some("id-b"), None);
        assert_eq!(id.as_deref(), Some("id-b"));
        assert_eq!(name, "测试 B");

        // 名称提示优先（删除服务器后仍保留名称快照）
        let (id, name) = resolve_audit_server(&store, Some("id-a"), Some("删除前的名字"));
        assert_eq!(id.as_deref(), Some("id-a"));
        assert_eq!(name, "删除前的名字");

        // 解析不到时原样保留引用
        let (id, name) = resolve_audit_server(&store, Some("ghost"), None);
        assert_eq!(id.as_deref(), Some("ghost"));
        assert!(name.is_empty());

        // 批量操作：无 id，只有描述性名称
        let (id, name) = resolve_audit_server(&store, None, Some("批量 ×3 台"));
        assert!(id.is_none());
        assert_eq!(name, "批量 ×3 台");

        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn download_cleanup_only_removes_old_files() {
        let dir = std::env::temp_dir().join(format!("sd-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.txt");
        let fresh = dir.join("fresh.txt");
        std::fs::write(&old, b"x").unwrap();
        std::fs::write(&fresh, b"y").unwrap();
        // 把 old 的 mtime 调到 30 天前
        let thirty_days_ago =
            std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(thirty_days_ago)
            .unwrap();

        cleanup_ai_downloads(&dir, 7);
        assert!(!old.exists(), "超过保留期的下载件应被删除");
        assert!(fresh.exists(), "保留期内的下载件不得删除");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
