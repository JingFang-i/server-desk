//! 同步授权、握手及下发都校验资产版本和当前策略。模型回复不能直接构造 SSH 指令。
use super::{
    incident::Transition,
    probes::{self, Numbers, Probe, Snapshot},
    runtime::cancelled,
    topology::{Binding, Service},
};
use crate::{
    health::Source,
    ipc, ops, review,
    ssh::ConnParams,
    state::AppState,
    store::{ServerRow, Store},
    tool_error::{ToolError, ToolResult},
};
use shared::action;
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub(crate) struct Duty {
    pub ticket: String,
    pub version: String,
    pub model: bool,
    pub provider: Option<String>,
}

#[derive(Clone)]
pub(super) struct Scope {
    pub source: Source,
    pub version: i64,
    pub duty: Option<Duty>,
}

pub(super) fn topology(state: &AppState) -> Result<(i64, Vec<Service>), String> {
    let dek = state.vault.dek_for_display().map_err(|_| "请解锁保险库")?;
    let (version, mut nodes) = state.store.services(&dek)?;
    nodes.retain(|n| state.guard.check_health(&state.store, n.owner()).is_ok());
    if !state.vault.is_unlocked() {
        return Err("保险库已锁定".into());
    }
    Ok((version, nodes))
}

pub(super) fn confirm(state: &AppState, row: &ServerRow) -> Result<(), String> {
    if !state.vault.is_unlocked() {
        return Err("保险库已锁定".into());
    }
    state.guard.check_health(&state.store, &row.id)?;
    if state
        .store
        .get(&row.id)?
        .is_none_or(|r| ops::asset_revision(&r) != ops::asset_revision(row))
    {
        return Err("目标资产或授权已更新，请重新选择".into());
    }
    Ok(())
}

pub(super) fn actor(source: Source) -> &'static str {
    match source {
        Source::Manual => "user",
        Source::Watch => "system",
        Source::Mcp => "ai",
    }
}

impl Scope {
    fn unchanged(&self, store: &Store, id: &str) -> ToolResult<()> {
        if cancelled() {
            return Err(ToolError::rejected("任务已取消"));
        }
        if store.topology_version()? != self.version {
            return Err(ToolError::rejected("服务拓扑已变更"));
        }
        if let Some(rule) = &self.duty {
            if !store.duty_active(id, rule)? {
                return Err(ToolError::rejected("值守授权已撤销"));
            }
        }
        Ok(())
    }

    pub(super) fn verify(&self, state: &AppState, row: &ServerRow) -> ToolResult<()> {
        self.unchanged(&state.store, &row.id)?;
        confirm(state, row).map_err(ToolError::rejected)
    }

    pub(super) fn params(
        &self,
        state: &AppState,
        row: &ServerRow,
        script: &str,
        change: Option<&str>,
    ) -> ToolResult<ConnParams> {
        self.verify(state, row)?;
        let mut params = ops::health_params(
            state,
            row.clone(),
            self.duty.as_ref().map(|d| d.ticket.clone()),
        )?;
        let previous = params.check.take().ok_or("缺少访问校验")?;
        let (guard, store, id) = (state.guard.clone(), state.store.clone(), row.id.clone());
        let (scope, script, change) = (self.clone(), script.to_owned(), change.map(str::to_owned));
        params.check = Some(Arc::new(move || {
            previous()?;
            scope.unchanged(&store, &id)?;
            guard
                .check_workbench(&store, &id, &script, change.as_deref())
                .map_err(ToolError::rejected)
        }));
        params.check_access()?;
        Ok(params)
    }

    async fn read<T>(
        &self,
        state: &AppState,
        row: &ServerRow,
        script: &str,
        action: &str,
        description: &str,
        decode: impl FnOnce(&str) -> Option<T>,
    ) -> ToolResult<T> {
        let result = async {
            let params = self.params(state, row, script, None)?;
            let exec = state.ssh.exec(
                &state.store,
                &row.id,
                &params,
                script,
                Duration::from_secs(7),
            );
            let received = tokio::time::timeout(Duration::from_secs(12), exec).await;
            params.check_access()?;
            let output = received
                .map_err(|_| "只读采集超时")?
                .map_err(|_| "采集未完成")?;
            if output.timed_out
                || output.truncated
                || output.exit_code != Some(0)
                || output.stdout.len() > 1024
            {
                return Err(ToolError::from("未取得完整证据"));
            }
            decode(&review::display_text(state, &output.stdout))
                .ok_or_else(|| ToolError::from("当前主机不支持此项或输出无效"))
        }
        .await;
        ops::audit(
            state,
            actor(self.source),
            Some(&row.id),
            action,
            description,
            match &result {
                Ok(_) => "ok",
                Err(ToolError::Rejected(_)) => "rejected",
                Err(_) => "failed",
            },
        );
        result
    }

    pub(super) async fn probe(
        &self,
        state: &AppState,
        row: &ServerRow,
        step: Probe,
    ) -> ToolResult<Numbers> {
        self.read(
            state,
            row,
            &step.command(),
            action::EVIDENCE,
            step.label(),
            |s| step.parse(s),
        )
        .await
    }

    /// 修复过程中取得的瞬时状态只用于验证。待稳定性和实例归属已确认后才更新事件。
    pub(super) async fn peek(
        &self,
        state: &AppState,
        row: &ServerRow,
        binding: &Binding,
    ) -> ToolResult<Snapshot> {
        if row.id != binding.config.server_id {
            return Err(ToolError::rejected("服务归属已变更"));
        }
        let script = probes::service_command(&binding.config)?;
        let observed = self
            .read(
                state,
                row,
                &script,
                action::SERVICE_CHECK,
                "检查登记的服务与监听端口",
                |s| probes::service_result(&binding.config, shared::unix_ms(), s),
            )
            .await;
        self.verify(state, row)?;
        let snapshot = match observed {
            Ok(s) => s,
            Err(e @ ToolError::Rejected(_)) => return Err(e),
            Err(_) => Snapshot::unknown(shared::unix_ms()),
        };
        Ok(snapshot)
    }

    pub(super) fn publish(
        &self,
        state: &AppState,
        row: &ServerRow,
        binding: &Binding,
        snapshot: &Snapshot,
    ) -> ToolResult<Option<Transition>> {
        self.verify(state, row)?;
        if row.id != binding.config.server_id {
            return Err(ToolError::rejected("服务归属已变更"));
        }
        Ok(state.store.record_service_check(
            &ops::asset_revision(row),
            binding,
            &snapshot.check,
            ipc::request_id().as_deref(),
        )?)
    }

    /// 单元或端口不可读时写入未知，不能把旧的可用样本拿作修复验证。
    pub(super) async fn observe(
        &self,
        state: &AppState,
        row: &ServerRow,
        binding: &Binding,
    ) -> ToolResult<(Snapshot, Option<Transition>)> {
        let snapshot = self.peek(state, row, binding).await?;
        let event = self.publish(state, row, binding, &snapshot)?;
        Ok((snapshot, event))
    }
}
