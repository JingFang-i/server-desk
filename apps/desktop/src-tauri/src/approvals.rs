//! AI 高危操作审批队列：MCP 提交 → 应用弹窗（前端轮询/事件）→ 用户批准或拒绝；
//! 超时（120s）或队列清理时丢弃发送端，等待方收到 Err 一律按拒绝处理（fail-closed）。

use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

mod reasons;
pub(crate) use reasons::{reason_label, review_reason, ApprovalStats};

pub const APPROVAL_TTL: Duration = Duration::from_secs(120);

/// 申请原因和目标在登记时确定。后台审查可以更新模型意见和长期授权资格。
pub(crate) struct ApprovalContext<'a> {
    pub reason: &'a str,
    pub ai_note: Option<&'a ApprovalReview>,
    pub remember_count: usize,
}

/// 仅普通命令可接收长期授权。回执由原执行管线在落库后发送，窗口不能指定命令或资产。
#[derive(Debug)]
pub(crate) enum Reply {
    Once(bool),
    Always(oneshot::Sender<Result<(), String>>),
}

pub(crate) fn permits_grant(note: Option<&ApprovalReview>) -> bool {
    note.is_none_or(|n| matches!(n.verdict, "allow" | "review")
        && matches!(n.risk, Some("low" | "medium")))
}

#[derive(Debug, Clone, Serialize)]
pub struct ApprovalReview {
    pub verdict: &'static str,
    pub risk: Option<&'static str>,
    pub reason: String,
    pub cached: bool,
}

/// 已解锁的审批界面共用脱敏预览，通知只使用简短摘要。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalPreview {
    pub targets: Vec<String>,
    pub changes: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApproval {
    /// 主窗口与气泡提交决定时都要带回看到的意见版本。
    pub(crate) revision: u32,
    pub(crate) remember_count: usize,
    pub request_id: Option<String>,
    pub id: String,
    pub server_id: String,
    pub server_name: String,
    pub command: String,
    pub preview: ApprovalPreview,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub approval_reason: String,
    /// AI 审查意见（R8.4）：审查层给出的理由/降级说明，审批卡直接展示。
    /// 静态规则触发且审查未介入时为 None——不占位、不误导。
    pub ai_note: Option<ApprovalReview>,
    pub created_at: String,
    pub expires_at: String,
}

impl PendingApproval {
    pub fn notification_summary(&self) -> Self {
        Self {
            revision: 0,
            remember_count: 0,
            id: self.id.clone(),
            request_id: None,
            server_id: self.server_id.clone(),
            server_name: self.server_name.clone(),
            command: crate::text::summary(&self.command, crate::text::SUMMARY_MAX),
            preview: ApprovalPreview::default(),
            approval_reason: String::new(),
            ai_note: None,
            created_at: self.created_at.clone(),
            expires_at: self.expires_at.clone(),
        }
    }
}

struct Entry {
    pending: PendingApproval,
    possible_grants: usize,
    tx: oneshot::Sender<Reply>,
    deadline: Instant,
}

#[derive(Clone, Default)]
pub struct Approvals {
    inner: Arc<Mutex<HashMap<String, Entry>>>,
}

impl Approvals {
    /// 登记一条待审批操作；调用方持有 rx 等待决定。
    pub fn create_with_preview(
        &self,
        server_id: &str,
        server_name: &str,
        command: &str,
        context: Option<ApprovalContext<'_>>,
        tx: oneshot::Sender<Reply>,
        preview: ApprovalPreview,
    ) -> PendingApproval {
        let id = uuid::Uuid::new_v4().to_string();
        let now = chrono::Utc::now();
        let ttl = crate::ipc::remaining_budget().unwrap_or(APPROVAL_TTL).min(APPROVAL_TTL);
        let possible_grants = if preview.truncated || preview.changes.is_some() {
            0
        } else {
            context.as_ref().map_or(0, |c| c.remember_count)
        };
        let note = context.as_ref().and_then(|c| c.ai_note);
        let pending = PendingApproval {
            revision: 0,
            remember_count: if permits_grant(note) { possible_grants } else { 0 },
            request_id: crate::ipc::request_id(),
            id: id.clone(),
            server_id: server_id.to_string(),
            server_name: server_name.to_string(),
            command: command.to_string(),
            preview,
            approval_reason: context.as_ref().map(|c| reason_label(c.reason, None)).unwrap_or_default(),
            ai_note: context.and_then(|c| c.ai_note.cloned()),
            created_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::milliseconds(ttl.as_millis() as i64)).to_rfc3339(),
        };
        let entry = Entry {
            pending: pending.clone(),
            possible_grants,
            tx,
            deadline: Instant::now() + ttl,
        };
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).insert(id, entry);
        pending
    }

    /// 审批可能已被处理，只有有效待审批项才更新意见。
    pub fn set_ai_note(&self, id: &str, note: Option<ApprovalReview>) -> bool {
        let mut entries = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = entries.get_mut(id).filter(|e| !e.tx.is_closed() && e.deadline > Instant::now()) else {
            return false;
        };
        entry.pending.remember_count = if note.is_some() && permits_grant(note.as_ref()) {
            entry.possible_grants
        } else { 0 };
        entry.pending.ai_note = note;
        entry.pending.revision += 1;
        true
    }

    pub fn decide(&self, id: &str, approve: bool, revision: u32) -> Result<(), &'static str> {
        self.deliver(id, Reply::Once(approve), revision, false)
    }

    /// 只有主窗口可以决定预览被截断的审批。
    pub(crate) fn decide_from_pet(&self, id: &str, approve: bool, revision: u32) -> bool {
        self.deliver(id, Reply::Once(approve), revision, true).is_ok()
    }

    pub(crate) async fn always_allow(&self, id: &str, revision: u32, from_pet: bool) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.deliver(id, Reply::Always(tx), revision, from_pet)?;
        rx.await.map_err(|_| "原请求已结束，未收到授权回执")?
    }

    /// 版本核对和取出发送端在同一把锁下完成。意见更新后，旧点击不能移除等待中的请求。
    fn deliver(&self, id: &str, reply: Reply, revision: u32, from_pet: bool) -> Result<(), &'static str> {
        const EXPIRED: &str = "审批不存在或已过期";
        let mut entries = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let entry = entries.get(id).ok_or(EXPIRED)?;
        if entry.deadline <= Instant::now() || entry.tx.is_closed() {
            entries.remove(id);
            return Err(EXPIRED);
        }
        if revision != entry.pending.revision {
            return Err("审批内容已更新，请重新核对");
        }
        if matches!(reply, Reply::Always(_)) && entry.pending.remember_count == 0 {
            return Err("本次操作不支持总是允许，请重新核对");
        }
        if from_pet && !matches!(reply, Reply::Once(false)) && entry.pending.preview.truncated {
            return Err("预览已截断，请在审批中心核对");
        }
        let entry = entries.remove(id).ok_or(EXPIRED)?;
        entry.tx.send(reply).map_err(|_| EXPIRED)
    }

    /// 托盘只读有效数量和最早期限，不复制命令、目标等内容，也不改变审批队列。
    pub(crate) fn pending_timer(&self) -> Option<(u32, Instant)> {
        let entries = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        let mut deadlines = entries.values()
            .filter(|entry| !entry.tx.is_closed() && entry.deadline > now)
            .map(|entry| entry.deadline);
        let first = deadlines.next()?;
        Some(deadlines.fold((1, first), |(count, earliest), time| {
            (count + 1, earliest.min(time))
        }))
    }

    /// 当前待审批列表（惰性清理过期项：丢弃 tx → 等待方按拒绝处理）。
    pub fn pending(&self) -> Vec<PendingApproval> {
        let mut map = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        map.retain(|_, e| !e.tx.is_closed() && e.deadline > now);
        let mut list: Vec<PendingApproval> =
            map.values().map(|e| e.pending.clone()).collect();
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        list
    }
}

#[cfg(test)]
#[test]
fn pet_decisions_require_the_current_preview_and_are_single_use() {
    let queue = Approvals::default();
    let request = |truncated| {
        let (tx, rx) = oneshot::channel();
        let pending = queue.create_with_preview("id", "测试", "测试", None, tx,
            ApprovalPreview { truncated, ..Default::default() });
        (pending.id, rx)
    };
    let (id, mut rx) = request(false);
    assert!(queue.set_ai_note(&id, Some(ApprovalReview {
        verdict: "review", risk: Some("medium"), reason: "模拟更新".into(), cached: false,
    })));
    assert!(!queue.decide_from_pet(&id, true, 0));
    assert!(queue.decide_from_pet(&id, true, 1));
    assert!(matches!(rx.try_recv(), Ok(Reply::Once(true))));
    assert!(queue.decide(&id, false, 1).is_err());
    let (short, mut short_rx) = request(true);
    assert!(!queue.decide_from_pet(&short, true, 0));
    assert!(queue.decide_from_pet(&short, false, 0));
    assert!(matches!(short_rx.try_recv(), Ok(Reply::Once(false))));
    let (expired, _rx) = request(false);
    queue.inner.lock().unwrap().get_mut(&expired).unwrap().deadline = Instant::now();
    assert!(!queue.decide_from_pet(&expired, true, 0));
}

#[cfg(test)]
#[test]
fn tray_counts_only_requests_that_can_still_be_decided() {
    let queue = Approvals::default();
    let request = || {
        let (tx, rx) = oneshot::channel();
        let item = queue.create_with_preview("id", "测试", "测试", None, tx, Default::default());
        (item.id, rx)
    };
    assert!(queue.pending_timer().is_none());
    let (first, _first_rx) = request();
    let (_, second_rx) = request();
    let (third, _third_rx) = request();
    assert_eq!(queue.pending_timer().unwrap().0, 3);
    drop(second_rx);
    queue.inner.lock().unwrap().get_mut(&first).unwrap().deadline = Instant::now();
    assert_eq!(queue.pending_timer().unwrap().0, 1);
    assert_eq!(queue.inner.lock().unwrap().len(), 3);
    assert!(queue.decide(&third, false, 0).is_ok());
    assert!(queue.pending_timer().is_none());
}

#[cfg(test)]
#[test]
fn review_note_updates_pending_entry_only() {
    let approvals = Approvals::default();
    let (tx, mut rx) = oneshot::channel();
    let waiting = ApprovalReview { verdict: "pending", risk: None, reason: String::new(), cached: false };
    let pending = approvals.create_with_preview(
        "server", "服务器", "uptime",
        Some(ApprovalContext { reason: "严格分组要求人工审批", ai_note: Some(&waiting), remember_count: 0 }),
        tx, ApprovalPreview::default(),
    );
    assert_eq!(approvals.pending()[0].ai_note.as_ref().unwrap().verdict, "pending");
    assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    let note = ApprovalReview {
        verdict: "review",
        risk: Some("medium"),
        reason: "建议人工确认".into(),
        cached: false,
    };
    assert!(approvals.set_ai_note(&pending.id, Some(note.clone())));
    assert_eq!(approvals.pending()[0].ai_note.as_ref().map(|note| note.reason.as_str()), Some("建议人工确认"));
    assert_eq!(approvals.pending()[0].approval_reason, "严格分组");
    assert_eq!(approvals.decide(&pending.id, true, pending.revision), Err("审批内容已更新，请重新核对"));
    assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    let current = approvals.pending().pop().unwrap();
    assert_eq!(serde_json::to_value(&current).unwrap()["revision"], 1);
    assert!(approvals.decide(&pending.id, true, current.revision).is_ok());
    assert!(matches!(rx.try_recv(), Ok(Reply::Once(true))));
    assert!(!approvals.set_ai_note(&pending.id, Some(note)));
}

#[test]
fn notification_omits_details_reserved_for_approval_center() {
    let approvals = Approvals::default();
    let (tx, _rx) = oneshot::channel();
    let preview = ApprovalPreview {
        targets: vec!["仅审批中心可见的目标".into()],
        changes: Some("差异正文".into()),
        truncated: true,
    };
    let command = "多行命令\n".repeat(50);
    let item = approvals.create_with_preview("test", "测试资产", &command,
        Some(ApprovalContext { reason: "file_write", ai_note: None, remember_count: 0 }), tx, preview);
    let summary = item.notification_summary();
    assert_eq!(serde_json::to_value(&item).unwrap()["approvalReason"], "写入文件");
    assert!(serde_json::to_value(&summary).unwrap().get("approvalReason").is_none());
    assert_eq!(summary.command.chars().count(), crate::text::SUMMARY_MAX);
    assert!(!summary.command.contains('\n'));
    assert!(summary.preview.targets.is_empty() && summary.preview.changes.is_none());
    assert_eq!(approvals.pending()[0].preview.changes.as_deref(), Some("差异正文"));
}
