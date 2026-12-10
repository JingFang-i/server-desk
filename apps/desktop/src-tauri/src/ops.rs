//! 统一命令执行管线：手动（user/manual）与 AI（mcp）共用。
//! AI 路径叠加：allow_ai 检查 → 泄露防护 → 黑名单拦截 → 人工审批 → 输出脱敏。
//! 所有路径写审计（detail 脱敏）。

use crate::guard::Decision;
use crate::ssh::{ConnParams, ExecResult};
use crate::state::AppState;
use crate::store::Store;
use crate::text::{truncate, APPROVAL_DETAIL_MAX, AUDIT_DETAIL_MAX, SERVER_NAME_MAX};
use shared::{AuthMethod, ServerConfig};
use std::sync::Arc;
use std::time::Duration;
use tauri::Emitter;

/// 解密并加载单台服务器配置（按 id 或精确名称解析）。
pub fn load_server_config(state: &AppState, id_or_name: &str) -> Result<ServerConfig, String> {
    let dek = state.vault.dek().map_err(|e| e.to_string())?;
    let row = state
        .store
        .get(id_or_name)?
        .or_else(|| {
            state
                .store
                .find_by_name(id_or_name)
                .ok()
                .flatten()
        })
        .ok_or_else(|| format!("找不到服务器「{id_or_name}」"))?;
    let plain = crate::crypto::decrypt(&dek, &row.secret_blob)?;
    let auth: AuthMethod =
        serde_json::from_slice(&plain).map_err(|e| format!("凭据数据损坏: {e}"))?;
    let tags: Vec<String> = serde_json::from_str(&row.tags).unwrap_or_default();
    Ok(ServerConfig {
        id: row.id.clone(),
        name: row.name.clone(),
        host: row.host.clone(),
        port: row.port,
        username: row.username.clone(),
        auth,
        group: row.group_name.clone(),
        tags,
        notes: row.notes.clone(),
        allow_ai: row.allow_ai,
        created_at: row.created_at.clone(),
        updated_at: row.updated_at.clone(),
    })
}

pub fn conn_params(cfg: &ServerConfig) -> ConnParams {
    ConnParams {
        host: cfg.host.clone(),
        port: cfg.port,
        username: cfg.username.clone(),
        auth: cfg.auth.clone(),
    }
}

/// 由服务器行直接组装连接参数：批量执行路径用，避免再抄一遍凭据解密逻辑。
fn conn_params_from_row(
    vault: &crate::vault::Vault,
    row: &crate::store::ServerRow,
) -> Result<ConnParams, String> {
    let dek = vault.dek().map_err(|e| e.to_string())?;
    let plain = crate::crypto::decrypt(&dek, &row.secret_blob)?;
    let auth: AuthMethod =
        serde_json::from_slice(&plain).map_err(|e| format!("凭据数据损坏: {e}"))?;
    Ok(ConnParams {
        host: row.host.clone(),
        port: row.port,
        username: row.username.clone(),
        auth,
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
pub async fn with_session<F>(session: String, fut: F) -> F::Output
where
    F: std::future::Future,
{
    AI_SESSION.scope(session, fut).await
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
    let sanitized = state.guard.sanitize(detail);
    let (resolved_id, resolved_name) = resolve_audit_server(&state.store, server_id, server_name);
    let detail = truncate(&sanitized, AUDIT_DETAIL_MAX);
    if let Err(e) = state.store.insert_audit(
        &chrono::Utc::now().to_rfc3339(),
        &session,
        source,
        resolved_id.as_deref(),
        &resolved_name,
        action,
        &detail,
        outcome,
    ) {
        // 审计写不进去必须留下痕迹：计数 + stderr，供设置页/日志发现，不再静默。
        let n = state
            .audit_failures
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        eprintln!("审计写入失败（累计 {n} 次）: {e} | {action} {outcome}");
    }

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
    ai_note: Option<&crate::approvals::ApprovalReview>,
) -> (String, tokio::sync::oneshot::Receiver<bool>) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let safe_command = truncate(
        &state.guard.sanitize(summary.trim()),
        APPROVAL_DETAIL_MAX,
    );
    let safe_name = truncate(&state.guard.sanitize(server_name), SERVER_NAME_MAX);
    let pending = state
        .approvals
        .create(server_id, &safe_name, &safe_command, ai_note, tx);
    let _ = state.handle.emit("approvals-updated", ());
    let _ = state.handle.emit("approval-requested", pending.clone());
    crate::notify::approval_requested(&state.handle, &pending);
    (pending.id, rx)
}

/// 静态审批立即入队，模型只负责补充意见，且继承原调用会话。
fn start_static_approval(
    state: &Arc<AppState>,
    tool: &'static str,
    command: &str,
    decision: Decision,
    ctx: &crate::review::ReviewContext<'_>,
    server_id: Option<&str>,
    approval_label: &str,
) -> tokio::sync::oneshot::Receiver<bool> {
    let waiting = state.reviewer.config().enabled.then(|| crate::approvals::ApprovalReview {
        verdict: "pending",
        risk: None,
        reason: "模型意见就绪后会更新，当前可按静态规则处理审批".into(),
        cached: false,
    });
    let (id, rx) = register_approval(state, server_id.unwrap_or_default(), approval_label, command, waiting.as_ref());
    if waiting.is_some() {
        let state = Arc::clone(state);
        let command = command.to_string();
        let server_id = server_id.map(str::to_string);
        let group = ctx.group.map(str::to_string);
        let server_name = ctx.server_name.map(str::to_string);
        let batch_size = ctx.batch_size;
        tauri::async_runtime::spawn(with_session(current_session(), async move {
            let outcome = crate::review::review_and_merge(
                &state, tool, &command, decision,
                &crate::review::ReviewContext {
                    group: group.as_deref(), server_name: server_name.as_deref(), batch_size,
                },
                server_id.as_deref(),
            ).await;
            if state.approvals.set_ai_note(&id, outcome.ai_note) {
                let _ = state.handle.emit("approvals-updated", ());
            }
        }));
    }
    rx
}

async fn review_command(
    state: &Arc<AppState>,
    tool: &'static str,
    command: &str,
    decision: Decision,
    ctx: &crate::review::ReviewContext<'_>,
    server_id: Option<&str>,
    approval_label: &str,
) -> (crate::review::ReviewOutcome, Option<tokio::sync::oneshot::Receiver<bool>>) {
    // 配置损坏时连静态审批也不能先入队，避免在修复前执行命令。
    if let Some(error) = state.reviewer.load_error() {
        return (crate::review::ReviewOutcome {
            decision: Decision::Blocked(format!("{error}，请在设置中重新保存")),
            ai_note: None,
        }, None);
    }
    if matches!(decision, Decision::NeedsApproval(_)) {
        let rx = start_static_approval(state, tool, command, decision.clone(), ctx, server_id, approval_label);
        return (crate::review::ReviewOutcome { decision, ai_note: None }, Some(rx));
    }
    (crate::review::review_and_merge(state, tool, command, decision, ctx, server_id).await, None)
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
) -> Result<ExecResult, String> {
    let cfg = load_server_config(state, server_ref)?;
    ai_gate(state, &cfg, action, "模板命令")?;
    match state.guard.evaluate_fixed_template(command) {
        Decision::Blocked(reason) => {
            audit(
                state,
                "ai",
                Some(&cfg.id),
                action,
                "模板命令",
                "blocked",
            );
            return Err(format!("已拦截：{reason}"));
        }
        Decision::NeedsApproval(_) | Decision::Allow => {}
    }
    if state.guard.server_requires_approval(&state.store, &cfg.id)? {
        wait_file_approval(state, &cfg, command).await?;
    }
    let res = state
        .ssh
        .exec(
            &state.store,
            &cfg.id,
            &conn_params(&cfg),
            command,
            Duration::from_secs(timeout_secs.clamp(1, 300)),
        )
        .await;
    match &res {
        Ok(r) => {
            let out = state.guard.sanitize(&r.stdout);
            let err = state.guard.sanitize(&r.stderr);
            audit(
                state,
                "ai",
                Some(&cfg.id),
                action,
                &truncate(command, crate::text::COMMAND_DIGEST_MAX),
                &format!("exit={:?} bytes={}", r.exit_code, out.len() + err.len()),
            );
            Ok(ExecResult {
                stdout: out,
                stderr: err,
                exit_code: r.exit_code,
                truncated: r.truncated,
                timed_out: r.timed_out,
            })
        }
        Err(e) => {
            audit(
                state,
                "ai",
                Some(&cfg.id),
                action,
                &truncate(command, crate::text::COMMAND_DIGEST_MAX),
                &truncate(&e, crate::text::ERROR_MAX),
            );
            Err(e.clone())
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

fn validate_ai_dispatch(
    state: &AppState,
    command: &str,
    server_id: &str,
    approved: bool,
) -> Result<(), String> {
    if !state.guard.ai_enabled() || !state.vault.is_unlocked() {
        return Err("AI 接入已关闭或保险库已锁定，命令未执行".into());
    }
    match command_policy(state, command, server_id)? {
        Decision::Blocked(_) => Err("当前安全规则已阻止该命令".into()),
        Decision::NeedsApproval(_) if !approved => Err("当前安全规则要求审批，请重新提交".into()),
        _ => Ok(()),
    }
}

/// 执行一条命令。source: "manual"（用户）或 "ai"（MCP 管线）。
pub async fn run_command(
    state: &Arc<AppState>,
    server_ref: &str,
    command: &str,
    timeout_secs: u64,
    source: &str,
) -> Result<ExecResult, String> {
    let command = command.trim().to_string();
    if command.is_empty() {
        return Err("命令不能为空".into());
    }
    let mut cfg = load_server_config(state, server_ref)?;
    let timeout = Duration::from_secs(timeout_secs.clamp(1, 300));

    // ---- AI 专属安全管线 ----
    if source == "ai" {
        ai_gate(state, &cfg, shared::action::MCP_EXEC_COMMAND, &command)?;
        let decision = command_policy(state, &command, &cfg.id)?;
        // R8.2/R8.4：AI 审查层——只能收紧判定（静态 Blocked 不送审）；ai_note 附到审批卡
        let (outcome, pending) = review_command(
            state,
            shared::action::MCP_EXEC_COMMAND,
            &command,
            decision,
            &crate::review::ReviewContext {
                group: cfg.group.as_deref(),
                server_name: Some(&cfg.name),
                batch_size: None,
            },
            Some(&cfg.id),
            &cfg.name,
        )
        .await;
        let decision = outcome.decision;
        let approved = matches!(decision, Decision::NeedsApproval(_));
        match decision {
            Decision::Blocked(reason) => {
                audit(state, source, Some(&cfg.id), shared::action::MCP_EXEC_COMMAND, &command, "blocked");
                return Err(format!("已拦截：{reason}"));
            }
            Decision::NeedsApproval(reason) => {
                let rx = pending.unwrap_or_else(|| {
                    register_approval(state, &cfg.id, &cfg.name, &command, outcome.ai_note.as_ref()).1
                });
                audit(
                    state,
                    source,
                    Some(&cfg.id),
                    shared::action::MCP_APPROVAL_REQUESTED,
                    &command,
                    &reason,
                );
                let decided =
                    tokio::time::timeout(Duration::from_secs(crate::guard::APPROVAL_TIMEOUT_SECS), rx).await;
                let approved = matches!(decided, Ok(Ok(true)));
                if !approved {
                    audit(
                        state,
                        source,
                        Some(&cfg.id),
                        shared::action::MCP_EXEC_COMMAND,
                        &command,
                        "approval_denied_or_timeout",
                    );
                    return Err("审批被拒绝或已超时（120 秒），命令未执行".into());
                }
                audit(state, source, Some(&cfg.id), shared::action::MCP_APPROVAL_GRANTED, &command, "ok");
            }
            Decision::Allow => {}
        }
        let current = load_server_config(state, &cfg.id)?;
        ai_gate(state, &current, shared::action::MCP_EXEC_COMMAND, &command)?;
        if current.id != cfg.id || current.host != cfg.host || current.port != cfg.port
            || current.username != cfg.username || current.updated_at != cfg.updated_at
        {
            return Err("服务器配置已变化，请重新提交".into());
        }
        if let Err(reason) = validate_ai_dispatch(state, &command, &current.id, approved) {
            audit(state, "ai", Some(&current.id), shared::action::MCP_EXEC_COMMAND, &command, "blocked:policy_changed");
            return Err(reason);
        }
        cfg = current;
    }

    let res = state
        .ssh
        .exec(&state.store, &cfg.id, &conn_params(&cfg), &command, timeout)
        .await;

    let out = match res {
        Ok(r) if source == "ai" => ExecResult {
            stdout: state.guard.sanitize(&r.stdout),
            stderr: state.guard.sanitize(&r.stderr),
            exit_code: r.exit_code,
            truncated: r.truncated,
            timed_out: r.timed_out,
        },
        other => other?,
    };

    audit(
        state,
        source,
        Some(&cfg.id),
        if source == "ai" { shared::action::MCP_EXEC_COMMAND } else { "ssh_exec" },
        &command,
        &match &out {
            ExecResult { exit_code, timed_out, truncated, .. } => format!(
                "exit={exit_code:?}{}{}",
                if *timed_out { " timed_out" } else { "" },
                if *truncated { " truncated" } else { "" }
            ),
        },
    );
    Ok(out)
}

// ---------- SFTP：文件传输与远程文件读写 ----------

const AI_READ_FILE_CAP: u64 = 512 * 1024; // AI 读文件上限 512KB
const AI_WRITE_FILE_CAP: usize = 1024 * 1024; // AI 写文件上限 1MB
const UI_DOWNLOAD_CAP: u64 = 1024 * 1024 * 1024; // 界面下载上限 1GB

pub fn ai_gate(state: &AppState, cfg: &ServerConfig, action: &str, detail: &str) -> Result<(), String> {
    if !cfg.allow_ai {
        audit(state, "ai", Some(&cfg.id), action, detail, "blocked:not_allow_ai");
        return Err(format!("服务器「{}」未开放 AI 操作（allowAi=false）", cfg.name));
    }
    Ok(())
}

/// 请求一次人工审批：单机命令、文件写入、固定模板共用一条路径。
/// `summary` 由 [`register_approval`] 统一脱敏；`kind` 写入审计 outcome 便于区分来源。
pub(crate) async fn request_approval(
    state: &AppState,
    cfg: &ServerConfig,
    summary: &str,
    kind: &str,
) -> Result<(), String> {
    let (_, rx) = register_approval(state, &cfg.id, &cfg.name, summary, None);
    audit(
        state,
        "ai",
        Some(&cfg.id),
        shared::action::MCP_APPROVAL_REQUESTED,
        summary,
        kind,
    );
    let decided = tokio::time::timeout(
        Duration::from_secs(crate::guard::APPROVAL_TIMEOUT_SECS),
        rx,
    )
    .await;
    let approved = matches!(decided, Ok(Ok(true)));
    if !approved {
        audit(
            state,
            "ai",
            Some(&cfg.id),
            shared::action::MCP_APPROVAL_REQUESTED,
            summary,
            "approval_denied_or_timeout",
        );
        return Err("审批被拒绝或已超时（120 秒），操作未执行".into());
    }
    audit(state, "ai", Some(&cfg.id), shared::action::MCP_APPROVAL_GRANTED, summary, "ok");
    Ok(())
}

async fn wait_file_approval(state: &AppState, cfg: &ServerConfig, summary: &str) -> Result<(), String> {
    request_approval(state, cfg, summary, "file_write").await
}

// ---------- 远端路径真实化（符号链接防护） ----------

/// 把远端路径解析成真实路径（跟随符号链接）。
///
/// 路径保护原先只校验调用方提交的文本，SFTP 随后按远端文件系统解析，
/// `ln -s /etc/shadow /tmp/innocent` 这类别名即可绕过。这里先取 `readlink -f`
/// （文件不存在时退回 GNU 的 `readlink -m`），再对**解析结果**做黑名单判定；
/// 对端不支持这两个命令时原样返回，行为与之前一致。
///
/// 该命令由应用固定生成、路径经 `sh_quote` 注入，不是 AI 自由输入。
async fn resolve_remote_path(state: &AppState, cfg: &ServerConfig, path: &str) -> String {
    let q = crate::observe::sh_quote(path);
    let cmd = format!(
        "( readlink -f -- {q} 2>/dev/null || readlink -m -- {q} 2>/dev/null || printf '%s' {q} )"
    );
    match state
        .ssh
        .exec(
            &state.store,
            &cfg.id,
            &conn_params(cfg),
            &cmd,
            Duration::from_secs(10),
        )
        .await
    {
        Ok(r) => {
            let p = r.stdout.trim();
            if p.starts_with('/') && p != path {
                p.to_string()
            } else {
                path.to_string()
            }
        }
        Err(_) => path.to_string(),
    }
}

/// AI 读取远端路径的完整判定：原路径与解析后的真实路径都必须过泄露黑名单。
/// 任一路径判定为「需审批」（`.env` 等）时，整体返回审批（不降级为放行）。
pub(crate) async fn evaluate_remote_read(state: &AppState, cfg: &ServerConfig, path: &str) -> Decision {
    let mut approval: Option<String> = None;
    match state.guard.evaluate_read_path(path) {
        Decision::Blocked(reason) => return Decision::Blocked(reason),
        Decision::NeedsApproval(reason) => approval = Some(reason),
        Decision::Allow => {}
    }
    let real = resolve_remote_path(state, cfg, path).await;
    if real != path {
        match state.guard.evaluate_read_path(&real) {
            Decision::Blocked(reason) => {
                return Decision::Blocked(format!("{reason}（解析后真实路径：{real}）"));
            }
            Decision::NeedsApproval(reason) => {
                approval.get_or_insert(format!("{reason}（解析后真实路径：{real}）"));
            }
            Decision::Allow => {}
        }
    }
    match approval {
        Some(reason) => Decision::NeedsApproval(reason),
        None => Decision::Allow,
    }
}

/// 读取类工具遇到「需审批」时的处理：弹审批卡，批准后继续读（内容仍会脱敏）。
pub(crate) async fn ensure_read_approved(
    state: &AppState,
    cfg: &ServerConfig,
    action: &str,
    path: &str,
    decision: Decision,
) -> Result<(), String> {
    match decision {
        Decision::Blocked(reason) => {
            audit(state, "ai", Some(&cfg.id), action, path, "blocked");
            Err(format!("已拦截：{reason}"))
        }
        Decision::NeedsApproval(reason) => {
            let summary = format!("读取 {path}（{reason}）");
            request_approval(state, cfg, &summary, "read_env").await
        }
        Decision::Allow => Ok(()),
    }
}

/// AI 写入远端路径的完整判定：原路径与解析后的真实路径都必须过禁写名单。
/// 未被拦截时统一返回「需人工审批」，由调用方走审批流。
async fn evaluate_remote_write(state: &AppState, cfg: &ServerConfig, path: &str) -> Decision {
    if let Decision::Blocked(reason) = state.guard.evaluate_write_path(path) {
        return Decision::Blocked(reason);
    }
    let real = resolve_remote_path(state, cfg, path).await;
    if real != path {
        if let Decision::Blocked(reason) = state.guard.evaluate_write_path(&real) {
            return Decision::Blocked(format!("{reason}（解析后真实路径：{real}）"));
        }
    }
    Decision::NeedsApproval("AI 文件写入需人工审批".to_string())
}

/// 读取远程文件（source = "manual" 或 "ai"）。
pub async fn remote_read_file(
    state: &AppState,
    server_ref: &str,
    path: &str,
    source: &str,
) -> Result<(String, u64, bool), String> {
    let cfg = load_server_config(state, server_ref)?;
    if source == "ai" {
        ai_gate(state, &cfg, shared::action::MCP_READ_FILE, path)?;
        let decision = evaluate_remote_read(state, &cfg, path).await;
        ensure_read_approved(state, &cfg, shared::action::MCP_READ_FILE, path, decision).await?;
    }
    let res = state
        .ssh
        .sftp_read_file(
            &state.store,
            &cfg.id,
            &conn_params(&cfg),
            path,
            if source == "ai" { AI_READ_FILE_CAP } else { AI_READ_FILE_CAP * 4 },
        )
        .await;
    match res {
        Ok((data, full, truncated)) => {
            let content = if source == "ai" {
                state.guard.sanitize(&String::from_utf8_lossy(&data))
            } else {
                String::from_utf8_lossy(&data).to_string()
            };
            audit(
                state,
                source,
                Some(&cfg.id),
                if source == "ai" { shared::action::MCP_READ_FILE } else { "sftp_read" },
                path,
                &format!("size={full} truncated={truncated}"),
            );
            Ok((content, full, truncated))
        }
        Err(e) => {
            audit(state, source, Some(&cfg.id), shared::action::MCP_READ_FILE, path, &truncate(&e, 200));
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
) -> Result<u64, String> {
    let cfg = load_server_config(state, server_ref)?;
    if state.guard.is_readonly() {
        audit(state, "ai", Some(&cfg.id), shared::action::MCP_WRITE_FILE, path, "blocked:readonly");
        return Err("只读模式已开启：AI 不得写入文件".into());
    }
    if content.len() > AI_WRITE_FILE_CAP {
        return Err(format!("内容超过 {}MB 上限", AI_WRITE_FILE_CAP / 1024 / 1024));
    }
    if source == "ai" {
        ai_gate(state, &cfg, shared::action::MCP_WRITE_FILE, path)?;
        match evaluate_remote_write(state, &cfg, path).await {
            Decision::Blocked(reason) => {
                audit(state, source, Some(&cfg.id), shared::action::MCP_WRITE_FILE, path, "blocked");
                return Err(format!("已拦截：{reason}"));
            }
            Decision::NeedsApproval(_) => {
                wait_file_approval(
                    state,
                    &cfg,
                    &format!("写入文件 {path}（{} 字节）", content.len()),
                )
                .await?;
            }
            Decision::Allow => {}
        }
    }
    // 写前自动备份：原文件存在且 ≤1MB 时保存一份，供 restore_file 回滚
    let mut backup_note = String::new();
    if source == "ai" {
        if let Ok((orig, orig_size, false)) = state
            .ssh
            .sftp_read_file(&state.store, &cfg.id, &conn_params(&cfg), path, 1024 * 1024)
            .await
        {
            if orig_size <= 1024 * 1024 {
                // 备份内容含远程配置原文，可能带口令/令牌：用保险库 DEK 加密后落盘
                match state.vault.dek() {
                    Ok(dek) => {
                        if let Ok(meta) =
                            crate::fbackups::save_encrypted(&state.dir, &dek, &cfg.id, path, &orig)
                        {
                            backup_note = format!(" backup={}", meta.id);
                        }
                    }
                    Err(e) => eprintln!("写前备份跳过（保险库不可用）: {e}"),
                }
            }
        }
    }
    let res = state
        .ssh
        .sftp_write_file(&state.store, &cfg.id, &conn_params(&cfg), path, content.as_bytes())
        .await;
    match &res {
        Ok(n) => audit(
            state,
            source,
            Some(&cfg.id),
            if source == "ai" { shared::action::MCP_WRITE_FILE } else { "sftp_write" },
            path,
            &format!("bytes={n}{backup_note}"),
        ),
        Err(e) => audit(
            state,
            source,
            Some(&cfg.id),
            shared::action::MCP_WRITE_FILE,
            path,
            &truncate(e, 200),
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
) -> Result<u64, String> {
    let cfg = load_server_config(state, server_ref)?;
    let res = state
        .ssh
        .sftp_upload(&state.store, &cfg.id, &conn_params(&cfg), local_path, remote_path)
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
            &truncate(e, 200),
        ),
    }
    res
}

/// 界面：下载远程文件到本地。
pub async fn sftp_download_manual(
    state: &AppState,
    server_ref: &str,
    remote_path: &str,
    save_path: &str,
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
            &truncate(e, 200),
        ),
    }
    res
}

// ---------- R2：AI 文件能力（上传/下载/追加/回滚） ----------

/// 本地（ServerDesk 所在机器）读取防护：防止 AI 把本机敏感文件推到服务器。
/// 本地（ServerDesk 所在机器）读取防护：防止 AI 把本机敏感文件推到服务器。
/// `.env` 家族转人工审批；私钥等敏感路径仍硬拒。
async fn gate_local_read(
    state: &AppState,
    cfg: &ServerConfig,
    action: &str,
    local_path: &str,
) -> Result<(), String> {
    ai_gate(state, cfg, action, local_path)?;
    let decision = state.guard.evaluate_read_path(local_path);
    match decision {
        Decision::Blocked(reason) => {
            audit(state, "ai", Some(&cfg.id), action, local_path, "blocked:local_read");
            Err(format!("已拦截：{reason}（本地路径）"))
        }
        Decision::NeedsApproval(reason) => {
            let summary = format!("上传本地文件 {local_path}（{reason}）");
            request_approval(state, cfg, &summary, "read_env").await
        }
        Decision::Allow => Ok(()),
    }
}

/// AI 写远端路径的前置校验：解析真实路径后判定；被拦截即 Err，其余交给调用方的审批流。
async fn remote_write_rules(state: &AppState, cfg: &ServerConfig, action: &str, path: &str) -> Result<(), String> {
    match evaluate_remote_write(state, cfg, path).await {
        Decision::Blocked(reason) => {
            audit(state, "ai", Some(&cfg.id), action, path, "blocked");
            Err(format!("已拦截：{reason}"))
        }
        Decision::NeedsApproval(_) => Ok(()),
        Decision::Allow => Ok(()),
    }
}

/// AI 上传本地文件到服务器（本地与远端双重防护 + 审批）。
pub async fn ai_upload_file(
    state: &AppState,
    server_ref: &str,
    local_path: &str,
    remote_path: &str,
) -> Result<u64, String> {
    let cfg = load_server_config(state, server_ref)?;
    if state.guard.is_readonly() {
        audit(state, "ai", Some(&cfg.id), shared::action::MCP_UPLOAD_FILE, local_path, "blocked:readonly");
        return Err("只读模式已开启：AI 不得上传文件".into());
    }
    gate_local_read(state, &cfg, shared::action::MCP_UPLOAD_FILE, local_path).await?;
    remote_write_rules(state, &cfg, shared::action::MCP_UPLOAD_FILE, remote_path).await?;
    let summary = format!(
        "上传文件 {} → {}:{}",
        local_path, cfg.host, remote_path
    );
    wait_file_approval(state, &cfg, &summary).await?;
    let res = state
        .ssh
        .sftp_upload(&state.store, &cfg.id, &conn_params(&cfg), local_path, remote_path)
        .await;
    match &res {
        Ok(n) => audit(state, "ai", Some(&cfg.id), shared::action::MCP_UPLOAD_FILE, &format!("{local_path} → {remote_path}"), &format!("bytes={n}")),
        Err(e) => audit(state, "ai", Some(&cfg.id), shared::action::MCP_UPLOAD_FILE, &format!("{local_path} → {remote_path}"), &truncate(e, 200)),
    }
    res
}

/// AI 从服务器下载文件到应用受管目录（ai_downloads/），不允许写任意本地路径。
pub async fn ai_download_file(
    state: &AppState,
    server_ref: &str,
    remote_path: &str,
) -> Result<String, String> {
    let cfg = load_server_config(state, server_ref)?;
    ai_gate(state, &cfg, shared::action::MCP_DOWNLOAD_FILE, remote_path)?;
    let decision = evaluate_remote_read(state, &cfg, remote_path).await;
    ensure_read_approved(
        state,
        &cfg,
        shared::action::MCP_DOWNLOAD_FILE,
        remote_path,
        decision,
    )
    .await?;
    let downloads = state.dir.join("ai_downloads");
    std::fs::create_dir_all(&downloads).map_err(|e| format!("创建下载目录失败: {e}"))?;
    let base = remote_path.rsplit('/').next().unwrap_or("download");
    let safe_base: String = base
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' })
        .collect();
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let save_path = downloads.join(format!("{ts}-{safe_base}"));
    let res = state
        .ssh
        .sftp_download(
            &state.store,
            &cfg.id,
            &conn_params(&cfg),
            remote_path,
            &save_path.display().to_string(),
            100 * 1024 * 1024,
        )
        .await;
    match &res {
        Ok(n) => audit(state, "ai", Some(&cfg.id), shared::action::MCP_DOWNLOAD_FILE, remote_path, &format!("bytes={n} → {}", save_path.display())),
        Err(e) => audit(state, "ai", Some(&cfg.id), shared::action::MCP_DOWNLOAD_FILE, remote_path, &truncate(e, 200)),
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
) -> Result<u64, String> {
    let cfg = load_server_config(state, server_ref)?;
    if state.guard.is_readonly() {
        audit(state, "ai", Some(&cfg.id), shared::action::MCP_APPEND_FILE, path, "blocked:readonly");
        return Err("只读模式已开启：AI 不得追加文件".into());
    }
    ai_gate(state, &cfg, shared::action::MCP_APPEND_FILE, path)?;
    if content.len() > 512 * 1024 {
        return Err("追加内容超过 512KB 上限".into());
    }
    remote_write_rules(state, &cfg, shared::action::MCP_APPEND_FILE, path).await?;
    // 只读取「是否以换行结尾」用于排版，不参与写回：真正的写入是远端 APPEND，
    // 审批期间服务写入的新内容不会被整文件覆盖（原实现的丢失更新问题）。
    let existing = state
        .ssh
        .sftp_read_file(&state.store, &cfg.id, &conn_params(&cfg), path, 1024 * 1024)
        .await
        .map_err(|_| "远程文件不存在或不可读：append 仅限已有文件，新建请用 write_file".to_string())?;
    let needs_newline = !existing.0.is_empty() && !existing.0.ends_with(b"\n");
    let mut payload = Vec::with_capacity(content.len() + if needs_newline { 1 } else { 0 });
    if needs_newline {
        payload.push(b'\n');
    }
    payload.extend_from_slice(content.as_bytes());
    let summary = format!("追加内容到 {}（{} 字节）", path, payload.len());
    wait_file_approval(state, &cfg, &summary).await?;
    let res = state
        .ssh
        .sftp_append_file(&state.store, &cfg.id, &conn_params(&cfg), path, &payload)
        .await;
    match &res {
        Ok(n) => audit(state, "ai", Some(&cfg.id), shared::action::MCP_APPEND_FILE, path, &format!("bytes={n}")),
        Err(e) => audit(state, "ai", Some(&cfg.id), shared::action::MCP_APPEND_FILE, path, &truncate(e, 200)),
    }
    res
}

/// AI 回滚远程文件到某份写前备份（需审批；不做禁写名单拦截——回滚目标为人工批准过的原始状态）。
pub async fn ai_restore_file(
    state: &AppState,
    server_ref: &str,
    backup_id: &str,
) -> Result<u64, String> {
    let cfg = load_server_config(state, server_ref)?;
    if state.guard.is_readonly() {
        audit(state, "ai", Some(&cfg.id), shared::action::MCP_RESTORE_FILE, backup_id, "blocked:readonly");
        return Err("只读模式已开启：AI 不得回滚文件".into());
    }
    ai_gate(state, &cfg, shared::action::MCP_RESTORE_FILE, backup_id)?;
    let dek = state.vault.dek().map_err(|e| e.to_string())?;
    let (meta, content) =
        crate::fbackups::load_encrypted(&state.dir, &dek, backup_id).map_err(|e| e.to_string())?;
    if meta.server_id != cfg.id {
        return Err("备份不属于该服务器".into());
    }
    // 回滚等价于一次覆盖写：必须同样过禁写名单，否则可借旧备份覆盖
    // sshd_config / authorized_keys / .bashrc 等受保护路径。
    remote_write_rules(state, &cfg, shared::action::MCP_RESTORE_FILE, &meta.path).await?;
    let summary = format!(
        "回滚文件 {} 至备份 {}（{} 字节，备份于 {}）",
        meta.path, meta.id, meta.size, meta.ts
    );
    wait_file_approval(state, &cfg, &summary).await?;
    let res = state
        .ssh
        .sftp_write_file(&state.store, &cfg.id, &conn_params(&cfg), &meta.path, &content)
        .await;
    match &res {
        Ok(n) => audit(state, "ai", Some(&cfg.id), shared::action::MCP_RESTORE_FILE, &meta.path, &format!("backup={} bytes={n}", meta.id)),
        Err(e) => audit(state, "ai", Some(&cfg.id), shared::action::MCP_RESTORE_FILE, &meta.path, &truncate(e, 200)),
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
            match store.get(t)?.or_else(|| store.find_by_name(t).ok().flatten()) {
                Some(r) => {
                    if seen.insert(r.id.clone()) {
                        rows.push(r);
                    }
                }
                None => missing.push(t.to_string()),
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

/// 批量执行：命令经 guard 一次判定/一次审批；并发 5 路；每台独立 allow_ai、脱敏、审计。
pub async fn exec_batch(
    state: &Arc<AppState>,
    servers: Option<&[String]>,
    group: Option<&str>,
    command: &str,
    timeout_secs: u64,
) -> Result<serde_json::Value, String> {
    let command = command.trim().to_string();
    if command.is_empty() {
        return Err("命令不能为空".into());
    }
    let (rows, missing) = resolve_batch_targets(&state.store, servers, group)?;
    let timeout = Duration::from_secs(timeout_secs.clamp(5, 120));
    let eligible_count = rows.iter().filter(|row| row.allow_ai).count();
    let batch_label = format!("批量 ×{eligible_count} 台");
    let mut approved = false;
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
        let (outcome, pending) = review_command(
            state,
            shared::action::MCP_EXEC_BATCH,
            &command,
            decision,
            &crate::review::ReviewContext {
                group: None,
                server_name: None,
                batch_size: Some(eligible_count),
            },
            None,
            &batch_label,
        )
        .await;
        let decision = outcome.decision;
        match decision {
            Decision::Blocked(reason) => {
                audit_named(state, "ai", None, &batch_label, shared::action::MCP_EXEC_BATCH, &command, &format!("blocked:{reason}"));
                return Err(format!("已拦截：{reason}"));
            }
            Decision::NeedsApproval(reason) => {
                let rx = pending.unwrap_or_else(|| {
                    register_approval(state, "", &batch_label, &command, outcome.ai_note.as_ref()).1
                });
                audit_named(state, "ai", None, &batch_label, shared::action::MCP_APPROVAL_REQUESTED, &command, &format!("batch:{reason}"));
                let decided = tokio::time::timeout(
                    Duration::from_secs(crate::guard::APPROVAL_TIMEOUT_SECS),
                    rx,
                )
                .await;
                if !matches!(decided, Ok(Ok(true))) {
                    audit_named(state, "ai", None, &batch_label, shared::action::MCP_EXEC_BATCH, &command, "approval_denied_or_timeout");
                    return Err("审批被拒绝或已超时（120 秒），批量命令未执行".into());
                }
                approved = true;
                audit_named(state, "ai", None, &batch_label, shared::action::MCP_APPROVAL_GRANTED, &command, "batch");
            }
            Decision::Allow => {}
        }
    }

    // 并发执行（信号量限流 5）
    let sem = Arc::new(tokio::sync::Semaphore::new(5));
    let batch_session = current_session();
    let mut handles = Vec::new();
    for r in rows {
        let st = state.clone();
        let sem = sem.clone();
        let cmd = command.clone();
        handles.push(tokio::spawn(with_session(batch_session.clone(), async move {
            // 真·并发上限：拿到许可才发起远程操作，并持有到该台服务器执行结束。
            let _permit = match sem.acquire_owned().await {
                Ok(p) => p,
                Err(e) => {
                    return serde_json::json!({
                        "serverId": r.id, "name": r.name, "host": r.host,
                        "ok": false, "error": format!("并发许可获取失败: {e}"),
                    });
                }
            };
            let mut entry = serde_json::json!({
                "serverId": r.id, "name": r.name, "host": r.host,
            });
            if !r.allow_ai {
                entry["ok"] = serde_json::json!(false);
                entry["error"] = serde_json::json!("未开放 AI 操作（allowAi=false）");
                audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, "blocked:not_allow_ai");
                return entry;
            }
            let current = st.store.get(&r.id).and_then(|row| {
                let row = row.ok_or("服务器已移除，请重新提交")?;
                if !row.allow_ai {
                    return Err("该服务器的 AI 操作已关闭".into());
                }
                if row.updated_at != r.updated_at || row.host != r.host || row.port != r.port
                    || row.username != r.username || row.secret_blob != r.secret_blob
                {
                    return Err("服务器配置已变化，请重新提交".into());
                }
                validate_ai_dispatch(&st, &cmd, &row.id, approved)?;
                Ok(row)
            });
            let current = match current {
                Ok(row) => row,
                Err(reason) => {
                    entry["ok"] = serde_json::json!(false);
                    entry["error"] = serde_json::json!(reason);
                    audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, "blocked:policy_changed");
                    return entry;
                }
            };
            let params = match conn_params_from_row(&st.vault, &current) {
                Ok(p) => p,
                Err(e) => {
                    entry["ok"] = serde_json::json!(false);
                    entry["error"] = serde_json::json!(e);
                    audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, "error:credential");
                    return entry;
                }
            };
            let res = st.ssh.exec(&st.store, &r.id, &params, &cmd, timeout).await;
            match res {
                Ok(x) => {
                    let out = truncate(&st.guard.sanitize(&x.stdout), 4096);
                    let errout = truncate(&st.guard.sanitize(&x.stderr), 2048);
                    audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, &format!("exit={:?} bytes={}{}", x.exit_code, out.len(), if x.timed_out { " timed_out" } else { "" }));
                    // 读超时不等于执行成功：ok 为 false，但保留已收到的部分输出供排查
                    entry["ok"] = serde_json::json!(!x.timed_out);
                    entry["timedOut"] = serde_json::json!(x.timed_out);
                    entry["exitCode"] = serde_json::json!(x.exit_code);
                    entry["stdout"] = serde_json::json!(out);
                    entry["stderr"] = serde_json::json!(errout);
                    entry["truncated"] = serde_json::json!(x.truncated);
                    if x.timed_out {
                        entry["error"] = serde_json::json!("读取输出超时：远端可能仍在执行，结果为部分输出");
                    }
                }
                Err(e) => {
                    audit(&st, "ai", Some(&r.id), shared::action::MCP_EXEC_BATCH, &cmd, &truncate(&e, crate::text::ERROR_MAX));
                    entry["ok"] = serde_json::json!(false);
                    entry["error"] = serde_json::json!(truncate(&e, crate::text::ERROR_MAX));
                }
            }
            entry
        })));
    }

    let mut results = Vec::new();
    for h in handles {
        match h.await {
            Ok(v) => results.push(v),
            Err(e) => results.push(serde_json::json!({ "ok": false, "error": format!("任务异常: {e}") })),
        }
    }
    for m in &missing {
        results.push(serde_json::json!({ "ok": false, "error": format!("找不到服务器「{m}」") }));
    }

    let ok_count = results.iter().filter(|r| r["ok"] == serde_json::json!(true)).count();
    audit_named(
        state, "ai", None, &batch_label, shared::action::MCP_EXEC_BATCH, &command,
        &format!("done ok={ok_count}/{}", results.len()),
    );
    Ok(serde_json::json!({ "count": results.len(), "ok": ok_count, "results": results }))
}

#[cfg(test)]
mod r3_tests {
    use super::*;
    use crate::store::Store;

    fn row(id: &str, name: &str, group: Option<&str>) -> crate::store::ServerRow {
        crate::store::ServerRow {
            id: id.into(), name: name.into(), host: "10.0.0.1".into(), port: 22,
            username: "root".into(), auth_type: "password".into(), secret_blob: vec![0u8; 8],
            group_name: group.map(String::from), tags: "[]".into(), notes: None,
            allow_ai: true, created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(), sort_order: 0,
        }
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
