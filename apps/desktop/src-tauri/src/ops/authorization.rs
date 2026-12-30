//! 单机和批量共用命令审批。长期授权是用户对具体目标的决定，不能修改静态或模型判定。
use super::*;
use crate::approvals::permits_grant;
use crate::review::ReviewContext;
use crate::vault::Vault;
use std::collections::HashMap;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct CommandAccess {
    pub once: bool,
    pub low_risk_generation: Option<u64>,
    pub danger_only_generation: Option<u64>,
    pub grants: HashMap<String, Ticket>,
}

#[derive(Clone, Copy)]
struct Scope {
    policy: [u8; 32],
    review: (u64, bool),
    epoch: u64,
}

impl Scope {
    fn current(state: &AppState, command: &str) -> Option<Self> {
        let policy = state.guard.grant_policy(command)?;
        let epoch = state.vault.unlocked_epoch()?;
        if display_text(state, command) != command || state.reviewer.load_error().is_some() {
            return None;
        }
        Some(Self {
            policy,
            review: state.reviewer.approval_snapshot(),
            epoch,
        })
    }

    fn check(&self, state: &AppState, command: &str) -> ToolResult<()> {
        if state.vault.unlocked_epoch() != Some(self.epoch)
            || state.reviewer.approval_snapshot() != self.review
            || state.guard.grant_policy(command) != Some(self.policy)
            || display_text(state, command) != command
        {
            return Err(ToolError::rejected("长期授权的适用条件已变化，请重新提交"));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Ticket {
    id: String,
    scope: Scope,
}

impl Ticket {
    // 仅由 guarded_params 在重新核实资产、保险库和 AI 开关之后调用。
    pub(super) fn check(&self, state: &AppState, server: &str, command: &str) -> ToolResult<()> {
        self.scope.check(state, command)?;
        self.check_target(&state.guard, &state.store, server)
    }

    fn check_target(&self, guard: &Guard, store: &Store, server: &str) -> ToolResult<()> {
        enforce_group(guard, store, server, false)?;
        if !store.grant_active(server, &self.id)? {
            return Err(ToolError::rejected(crate::store::grants::STALE_GRANT));
        }
        Ok(())
    }
}

struct Plan {
    scope: Scope,
    missing: Vec<Target>,
    existing: HashMap<String, String>,
}

impl Plan {
    // 等待模型或用户期间，批量中标为「已有长期授权」的目标可能已经失效。
    fn check_existing(&self, guard: &Guard, store: &Store) -> ToolResult<()> {
        for (server, id) in &self.existing {
            Ticket {
                id: id.clone(),
                scope: self.scope,
            }
            .check_target(guard, store, server)?;
        }
        Ok(())
    }

    fn prepare(state: &AppState, command: &str, targets: &[Target]) -> Option<Self> {
        let scope = Scope::current(state, command)?;
        Self::lookup(
            scope,
            &state.guard,
            &state.store,
            &state.vault,
            command,
            targets,
        )
    }

    fn lookup(
        scope: Scope,
        guard: &Guard,
        store: &Store,
        vault: &Vault,
        command: &str,
        targets: &[Target],
    ) -> Option<Self> {
        if targets.is_empty()
            || targets
                .iter()
                .any(|t| guard.server_requires_approval(store, &t.id).unwrap_or(true))
        {
            return None;
        }
        let dek = vault.dek_for_display().ok()?;
        // 读取异常只能退回逐次审批。
        let existing = store
            .matching_grants(&dek, targets, command, scope.policy)
            .ok()?;
        let missing = targets
            .iter()
            .filter(|t| !existing.contains_key(&t.id))
            .cloned()
            .collect();
        Some(Self {
            scope,
            missing,
            existing,
        })
    }

    fn write_missing(
        &self,
        guard: &Guard,
        store: &Store,
        vault: &Vault,
        command: &str,
    ) -> ToolResult<HashMap<String, String>> {
        for server in self.existing.keys() {
            enforce_group(guard, store, server, false)?;
        }
        for t in &self.missing {
            verify_access(guard, store, vault, &t.id, &t.revision)?;
            enforce_group(guard, store, &t.id, false)?;
        }
        let dek = vault
            .dek_for_display()
            .map_err(|_| ToolError::rejected("保险库已锁定"))?;
        Ok(store.save_grants(
            &dek,
            &self.missing,
            &self.existing,
            command,
            self.scope.policy,
            || {
                if crate::ipc::remaining_budget().is_some_and(|t| t.is_zero()) {
                    return Err("原请求已结束，未保存授权".into());
                }
                vault.hold_unlocked_epoch(self.scope.epoch)
            },
        )?)
    }

    fn persist(&self, state: &AppState, command: &str) -> ToolResult<HashMap<String, String>> {
        self.scope.check(state, command)?;
        let saved = self.write_missing(&state.guard, &state.store, &state.vault, command)?;
        for server in saved.keys() {
            audit(
                state,
                "user",
                Some(server),
                "command_grant_save",
                command,
                "ok",
            );
        }
        let _ = state.handle.emit("command-grants-updated", ());
        Ok(saved)
    }

    fn apply(self, state: &AppState, command: &str, access: &mut CommandAccess) {
        for (server, id) in self.existing {
            audit(
                state,
                "ai",
                Some(&server),
                "command_grant_use",
                command,
                "ok",
            );
            access.grants.insert(
                server,
                Ticket {
                    id,
                    scope: self.scope,
                },
            );
        }
    }
}

pub(super) async fn authorize_command(
    state: &Arc<AppState>,
    tool: &'static str,
    command: &str,
    decision: Decision,
    ctx: &ReviewContext<'_>,
    server_id: Option<&str>,
    label: &str,
    mut preview: ApprovalPreview,
    targets: &[Target],
) -> ToolResult<CommandAccess> {
    let batch = server_id.is_none();
    let record = |action: &str, outcome: &str| {
        audit_named(state, "ai", server_id, label, action, command, outcome);
    };
    if let Some(error) = state.reviewer.load_error() {
        record(tool, "blocked");
        return Err(ToolError::rejected(format!("{error}，请在设置中重新保存")));
    }
    let mut plan = if !matches!(decision, Decision::Blocked(_))
        && (matches!(decision, Decision::NeedsApproval(_)) || state.reviewer.config().enabled)
    {
        Plan::prepare(state, command, targets)
    } else {
        None
    };
    // 没有可复用授权时，静态审批仍立即入队。已匹配的请求先等本次模型意见，避免虚假弹窗。
    // 先保留静态触发原因。合并后的说明可能已追加模型意见，不能重新拿它匹配规则名。
    let static_reason = match &decision {
        Decision::NeedsApproval(raw) => Some(reason_label(raw, None)),
        _ => None,
    };
    let (static_stage_status, static_stage_title, static_stage_summary) = match &decision {
        Decision::Allow => ("passed", "静态规则通过", "未命中拦截或强制审批规则"),
        Decision::Blocked(r) => ("blocked", "静态规则拦截", r.as_str()),
        Decision::NeedsApproval(r) => (
            "warn",
            "静态规则需确认",
            static_reason.as_deref().unwrap_or(r.as_str()),
        ),
    };
    let contextual_rule = static_reason
        .as_deref()
        .is_some_and(crate::guard::is_contextual_approval_reason);
    crate::task_trace::emit(
        state,
        "static_guard",
        static_stage_status,
        static_stage_title,
        static_stage_summary,
        Some(serde_json::json!({
            "staticVerdict": match decision {
                Decision::Allow => "allow",
                Decision::NeedsApproval(_) => "approval",
                Decision::Blocked(_) => "blocked",
            },
            "contextual": contextual_rule,
            "reason": static_stage_summary,
        })),
    );
    let review_cfg = state.reviewer.config();
    let defer_for_danger_only = review_cfg.enabled
        && review_cfg.effective_threshold()
            == crate::review::config::ApprovalThreshold::DangerousOnly
        && contextual_rule;
    let early = static_reason
        .as_ref()
        .filter(|_| !defer_for_danger_only && plan.as_ref().is_none_or(|p| p.existing.is_empty()));
    let mut access = CommandAccess::default();
    let (reason, rx) = if let Some(reason) = early {
        let count = plan.as_ref().map_or(0, |p| p.missing.len());
        let rx = start_static_approval(
            state, tool, command, reason, ctx, server_id, label, &preview, count,
        );
        crate::task_trace::emit(
            state,
            "approval",
            "running",
            "等待人工审批",
            reason,
            Some(serde_json::json!({ "source": "static", "reason": reason })),
        );
        (reason.clone(), rx)
    } else {
        let outcome =
            crate::review::review_and_merge(state, tool, command, decision, ctx, server_id).await;
        let reason = match outcome.decision {
            Decision::Blocked(reason) => {
                record(tool, "blocked");
                return Err(ToolError::rejected(format!("已拦截：{reason}")));
            }
            Decision::Allow => {
                access.low_risk_generation = outcome.low_risk_generation;
                access.danger_only_generation = outcome.danger_only_generation;
                if static_reason.is_some() && access.danger_only_generation.is_some() {
                    crate::task_trace::emit(
                        state,
                        "approval",
                        "skipped",
                        "AI 核验免审",
                        "仅高危模式下 AI 确认安全，已跳过人工审批",
                        Some(serde_json::json!({ "policyMode": "ai_cleared" })),
                    );
                }
                return Ok(access);
            }
            Decision::NeedsApproval(reason) => {
                static_reason.unwrap_or_else(|| reason_label(&reason, None))
            }
        };
        let note = outcome.ai_note.as_ref();
        if !permits_grant(note)
            || plan
                .as_ref()
                .is_some_and(|p| p.scope.review.1 != note.is_some())
        {
            plan = None;
        }
        if let Some(p) = plan.take() {
            if let Err(error) = p
                .scope
                .check(state, command)
                .and_then(|_| p.check_existing(&state.guard, &state.store))
            {
                record(tool, error.status(false));
                return Err(error);
            }
            if p.missing.is_empty() {
                p.apply(state, command, &mut access);
                crate::task_trace::emit(
                    state,
                    "approval",
                    "passed",
                    "命中长期授权",
                    "已复用本机保存的长期命令授权",
                    Some(serde_json::json!({ "source": "grant" })),
                );
                return Ok(access);
            }
            if !p.existing.is_empty() {
                // 批量预览的前几项与授权目标一一对应，未授权和缺失项在末尾。
                for (line, target) in preview.targets.iter_mut().zip(targets) {
                    line.push_str(if p.existing.contains_key(&target.id) {
                        "（已有长期授权）"
                    } else {
                        "（本次待审批）"
                    });
                }
            }
            plan = Some(p);
        }
        let count = plan.as_ref().map_or(0, |p| p.missing.len());
        let (_, rx) = register_approval(
            state,
            server_id.unwrap_or_default(),
            label,
            command,
            &reason,
            note,
            preview,
            count,
        );
        crate::task_trace::emit(
            state,
            "approval",
            "running",
            "等待人工审批",
            &reason,
            Some(serde_json::json!({ "source": "review", "reason": reason })),
        );
        (reason, rx)
    };
    let reason = if batch {
        format!("batch:{reason}")
    } else {
        reason
    };
    record(shared::action::MCP_APPROVAL_REQUESTED, &reason);
    let result = match await_approval(rx).await {
        Ok(Reply::Once(true)) => {
            access.once = true;
            match &plan {
                Some(p) if !p.existing.is_empty() => p
                    .scope
                    .check(state, command)
                    .and_then(|_| p.check_existing(&state.guard, &state.store)),
                _ => Ok(()),
            }
        }
        Ok(Reply::Always(ack)) => {
            let result = plan
                .as_ref()
                .ok_or_else(|| ToolError::rejected("本次不能长期授权"))
                .and_then(|p| {
                    p.persist(state, command).map(|ids| {
                        for (server, id) in ids {
                            access.grants.insert(server, Ticket { id, scope: p.scope });
                        }
                    })
                });
            let _ = ack.send(
                result
                    .as_ref()
                    .map(|_| ())
                    .map_err(|e| e.message().to_owned()),
            );
            result
        }
        Ok(Reply::Once(false)) => Err(ToolError::rejected("用户已拒绝审批，操作未下发")),
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        record(tool, error.status(false));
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
    if let Some(p) = plan {
        p.apply(state, command, &mut access);
    }
    record(
        shared::action::MCP_APPROVAL_GRANTED,
        if batch { "batch" } else { "ok" },
    );
    crate::task_trace::emit(
        state,
        "approval",
        "passed",
        "人工已批准",
        if batch { "批量命令已获人工批准" } else { "命令已获人工批准" },
        None,
    );
    Ok(access)
}
