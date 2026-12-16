use super::*;
use crate::approvals::{ApprovalReview, Approvals};
use crate::guard::{GuardRuleScope, GuardRules};
use std::path::Path;
use tokio::sync::oneshot;

const CMD: &str = "curl -fsS http://localhost:8080/health";
const KEY: [u8; 32] = [7; 32];

fn server(id: &str) -> ServerRow {
    ServerRow {
        id: id.into(),
        name: "同名节点".into(),
        host: "localhost".into(),
        port: 22,
        username: "demo".into(),
        auth_type: "password".into(),
        secret_blob: vec![0; 8],
        group_name: Some(id.into()),
        tags: "[]".into(),
        notes: None,
        allow_ai: true,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        sort_order: 0,
    }
}

fn fixture(path: &Path) -> (Store, Guard, Vault, [Target; 2]) {
    let store = Store::open(path).unwrap();
    let guard = Guard::load(&store);
    guard.set_ai_enabled(&store, true).unwrap();
    let vault = Vault::unlocked_for_test(KEY);
    let targets = ["a", "b"].map(|id| {
        let row = server(id);
        store.insert(&row).unwrap();
        Target {
            id: row.id.clone(),
            revision: asset_revision(&row),
        }
    });
    (store, guard, vault, targets)
}

fn lookup(
    store: &Store,
    guard: &Guard,
    vault: &Vault,
    text: &str,
    targets: &[Target],
) -> Option<Plan> {
    let scope = Scope {
        policy: guard.grant_policy(text)?,
        epoch: vault.unlocked_epoch()?,
        review: (0, false),
    };
    Plan::lookup(scope, guard, store, vault, text, targets)
}

#[tokio::test]
async fn always_ack_persists_exact_target_and_command_across_reopen() {
    let file = std::env::temp_dir().join(format!("sd-grants-{}", uuid::Uuid::new_v4()));
    let (store, guard, vault, targets) = fixture(&file);
    let queue = Approvals::default();
    assert!(matches!(guard.evaluate(CMD), Decision::NeedsApproval(_)));
    let plan = lookup(&store, &guard, &vault, CMD, &targets[..1]).unwrap();
    let (tx, rx) = oneshot::channel();
    let item = queue.create_with_preview(
        "a",
        "同名节点",
        CMD,
        Some(ApprovalContext {
            reason: "静态规则 · curl",
            ai_note: None,
            remember_count: plan.missing.len(),
        }),
        tx,
        ApprovalPreview::default(),
    );
    let (ack, _) = tokio::join!(queue.always_allow(&item.id, 0, false), async {
        let Reply::Always(done) = await_approval(rx).await.unwrap() else {
            panic!("没有收到授权")
        };
        plan.write_missing(&guard, &store, &vault, CMD).unwrap();
        done.send(Ok(())).unwrap();
    });
    ack.unwrap();
    assert!(queue.pending().is_empty());
    drop(store);
    // 仅检查本测试创建的临时授权表。
    let db = rusqlite::Connection::open(&file).unwrap();
    let sealed: Vec<u8> = db
        .query_row("SELECT sealed FROM command_grants", [], |r| r.get(0))
        .unwrap();
    assert!(!sealed
        .windows(CMD.len())
        .any(|bytes| bytes == CMD.as_bytes()));
    drop(db);
    let store = Store::open(&file).unwrap();
    let guard = Guard::load(&store);
    let saved = store.list_grants(&KEY).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].server_group, "a");
    assert_eq!(saved[0].server_address, "demo@localhost:22");
    assert_eq!(saved[0].command, CMD);
    assert!(lookup(&store, &guard, &vault, CMD, &targets[..1])
        .unwrap()
        .missing
        .is_empty());
    let batch = lookup(&store, &guard, &vault, CMD, &targets).unwrap();
    assert_eq!(batch.existing.get("a"), Some(&saved[0].id));
    assert_eq!(batch.missing, targets[1..]);
    for changed in [
        "curl -fsS http://localhost:8080/Health",
        "curl  -fsS http://localhost:8080/health",
        "curl -fsS http://localhost:8080/healthz",
    ] {
        assert!(lookup(&store, &guard, &vault, changed, &targets)
            .unwrap()
            .existing
            .is_empty());
    }
    batch.write_missing(&guard, &store, &vault, CMD).unwrap();
    let both = lookup(&store, &guard, &vault, CMD, &targets).unwrap();
    assert!(both.missing.is_empty());
    assert_eq!(both.existing["a"], saved[0].id);
    let ticket = Ticket {
        id: saved[0].id.clone(),
        scope: batch.scope,
    };
    ticket.check_target(&guard, &store, "a").unwrap();
    assert!(ticket.check_target(&guard, &store, "b").is_err());
    assert_eq!(
        store.revoke_grant(&ticket.id, &KEY).unwrap(),
        ("a".into(), Some(CMD.into()))
    );
    assert!(ticket.check_target(&guard, &store, "a").is_err());
    let again = lookup(&store, &guard, &vault, CMD, &targets).unwrap();
    assert_eq!(again.missing, targets[..1]);
    again.write_missing(&guard, &store, &vault, CMD).unwrap();
    assert!(ticket.check_target(&guard, &store, "a").is_err());
    drop(store);
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute(
        "UPDATE command_grants SET sealed=?1 WHERE server_id='b'",
        [sealed],
    )
    .unwrap();
    drop(db);
    let store = Store::open(&file).unwrap();
    let checked = lookup(&store, &guard, &vault, CMD, &targets).unwrap();
    assert_eq!(checked.missing, targets[1..]);
    // 调换过的密文不能冒充其他授权进入撤销审计。
    assert_eq!(
        store.revoke_grant(&both.existing["b"], &KEY).unwrap(),
        ("b".into(), None)
    );
    drop(store);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn ambiguous_server_name_never_selects_the_first_authorized_asset() {
    let (store, guard, vault, targets) = fixture(Path::new(":memory:"));
    let grant = lookup(&store, &guard, &vault, CMD, &targets[..1]).unwrap();
    grant.write_missing(&guard, &store, &vault, CMD).unwrap();
    assert!(store.find_by_name("同名节点").is_err());
    assert!(resolve_batch_targets(&store, Some(&["a".into(), "同名节点".into()]), None).is_err());
    let (rows, _) = resolve_batch_targets(&store, Some(&["b".into()]), None).unwrap();
    assert_eq!(rows[0].id, "b");
    assert!(lookup(&store, &guard, &vault, CMD, &targets[1..])
        .unwrap()
        .existing
        .is_empty());
    store.delete("a").unwrap();
    assert_eq!(store.find_by_name("同名节点").unwrap().unwrap().id, "b");
}

#[test]
fn concurrent_grant_confirmations_preserve_the_same_revocable_id() {
    let (store, guard, vault, targets) = fixture(Path::new(":memory:"));
    // 两个请求同时入队，均在第一次确认之前读取授权。
    let first = lookup(&store, &guard, &vault, CMD, &targets[..1]).unwrap();
    let second = lookup(&store, &guard, &vault, CMD, &targets[..1]).unwrap();
    let ids = first.write_missing(&guard, &store, &vault, CMD).unwrap();
    let again = second.write_missing(&guard, &store, &vault, CMD).unwrap();
    assert_eq!(ids, again);
    assert_eq!(store.list_grants(&KEY).unwrap().len(), 1);
    assert!(store.grant_active("a", &ids["a"]).unwrap());
    assert_eq!(store.revoke_grant(&ids["a"], &KEY).unwrap().0, "a");
    assert!(store.revoke_grant(&ids["a"], &KEY).is_err());
    assert!(!store.grant_active("a", &again["a"]).unwrap());
}

#[test]
fn changed_existing_grant_cancels_pending_batch_before_new_grants_are_saved() {
    let (store, guard, vault, targets) = fixture(Path::new(":memory:"));
    let first = lookup(&store, &guard, &vault, CMD, &targets[..1]).unwrap();
    let ids = first.write_missing(&guard, &store, &vault, CMD).unwrap();
    let batch = lookup(&store, &guard, &vault, CMD, &targets).unwrap();
    assert_eq!(batch.missing, targets[1..]);
    batch.check_existing(&guard, &store).unwrap();
    store.revoke_grant(&ids["a"], &KEY).unwrap();
    assert!(batch.check_existing(&guard, &store).is_err());
    assert!(batch.write_missing(&guard, &store, &vault, CMD).is_err());
    assert!(store.list_grants(&KEY).unwrap().is_empty());
    let replacement = first.write_missing(&guard, &store, &vault, CMD).unwrap();
    assert_ne!(replacement["a"], ids["a"]);
    assert!(store.revoke_grant(&ids["a"], &KEY).is_err());
    assert!(batch.check_existing(&guard, &store).is_err());
    assert!(batch.write_missing(&guard, &store, &vault, CMD).is_err());
    assert_eq!(store.list_grants(&KEY).unwrap().len(), 1);
}

#[tokio::test]
async fn cancelled_requests_and_restored_assets_do_not_inherit_grants() {
    let (store, guard, vault, targets) = fixture(Path::new(":memory:"));
    let plan = lookup(&store, &guard, &vault, CMD, &targets).unwrap();
    let (call, close) = crate::ipc::test_call();
    crate::ipc::with_call(Some(call), async {
        close();
        assert!(plan.write_missing(&guard, &store, &vault, CMD).is_err());
    })
    .await;
    assert!(store.list_grants(&KEY).unwrap().is_empty());
    plan.write_missing(&guard, &store, &vault, CMD).unwrap();
    store
        .apply_layout(&[
            ("a".into(), Some("a".into()), 9),
            ("b".into(), Some("新分组".into()), 0),
        ])
        .unwrap();
    let left = store.list_grants(&KEY).unwrap();
    assert_eq!(left.len(), 1);
    assert!(store.grant_active("a", &left[0].id).unwrap());
    store.restore_servers(&[server("a")], false).unwrap();
    assert!(store.list_grants(&KEY).unwrap().is_empty());
}

#[test]
fn stale_asset_group_vault_and_partial_writes_fail_closed() {
    let (store, guard, vault, targets) = fixture(Path::new(":memory:"));
    let plan = lookup(&store, &guard, &vault, CMD, &targets).unwrap();
    let policy = plan.scope.policy;
    let changed = GuardRules {
        strict_groups: vec!["b".into()],
        ..GuardRules::default()
    };
    guard
        .set_rules(&store, changed, GuardRuleScope::Policy)
        .unwrap();
    assert!(lookup(&store, &guard, &vault, CMD, &targets).is_none());
    assert!(plan.write_missing(&guard, &store, &vault, CMD).is_err());
    guard
        .set_rules(&store, GuardRules::default(), GuardRuleScope::Policy)
        .unwrap();
    let mut stale = targets.clone();
    stale[1].revision.push('x');
    assert!(store
        .save_grants(&KEY, &stale, &plan.existing, CMD, policy, || Ok(()))
        .is_err());
    assert!(store.list_grants(&KEY).unwrap().is_empty());
    assert!(store
        .save_grants(
            &KEY,
            &targets,
            &plan.existing,
            CMD,
            policy,
            || Err::<(), _>("调用结束".into())
        )
        .is_err());
    assert!(store.list_grants(&KEY).unwrap().is_empty());
    plan.write_missing(&guard, &store, &vault, CMD).unwrap();
    assert!(store
        .matching_grants(&[0; 32], &targets, CMD, policy)
        .unwrap()
        .is_empty());
    assert!(store
        .matching_grants(&KEY, &targets, CMD, [1; 32])
        .unwrap()
        .is_empty());
    store.update_secret_blob("a", &[2; 8]).unwrap();
    assert_eq!(store.list_grants(&KEY).unwrap().len(), 1);
    store.delete("b").unwrap();
    store.insert(&server("b")).unwrap();
    assert!(store.list_grants(&KEY).unwrap().is_empty());
    let mut row = server("a");
    row.allow_ai = false;
    store.update(&row).unwrap();
    assert!(plan.write_missing(&guard, &store, &vault, CMD).is_err());
    vault.lock();
    assert!(lookup(&store, &guard, &vault, CMD, &targets).is_none());
    assert!(plan.write_missing(&guard, &store, &vault, CMD).is_err());
}

#[tokio::test]
async fn grant_requires_current_eligible_review_and_original_request_receipt() {
    let queue = Approvals::default();
    let note = |verdict, risk| ApprovalReview {
        verdict,
        risk,
        reason: String::new(),
        cached: false,
    };
    let pending = note("pending", None);
    let (tx, rx) = oneshot::channel();
    let item = queue.create_with_preview(
        "a",
        "测试",
        CMD,
        Some(ApprovalContext {
            reason: "静态规则 · curl",
            ai_note: Some(&pending),
            remember_count: 1,
        }),
        tx,
        ApprovalPreview::default(),
    );
    assert_eq!(item.remember_count, 0);
    assert!(queue.always_allow(&item.id, 0, false).await.is_err());
    for (verdict, risk) in [
        ("deny", "low"),
        ("error", "medium"),
        ("local", "low"),
        ("review", "high"),
        ("review", "critical"),
    ] {
        assert!(queue.set_ai_note(&item.id, Some(note(verdict, Some(risk)))));
        let current = queue.pending().pop().unwrap();
        assert_eq!(current.remember_count, 0);
        assert!(queue
            .always_allow(&item.id, current.revision, true)
            .await
            .is_err());
    }
    assert!(queue.set_ai_note(&item.id, Some(note("review", Some("medium")))));
    let current = queue.pending().pop().unwrap();
    assert_eq!(current.remember_count, 1);
    assert_eq!(current.notification_summary().remember_count, 0);
    assert!(queue.always_allow(&item.id, 0, true).await.is_err());
    let (ack, _) = tokio::join!(
        queue.always_allow(&item.id, current.revision, true),
        async {
            let Reply::Always(done) = rx.await.unwrap() else {
                panic!("授权没有送达")
            };
            done.send(Err("写入失败".into())).unwrap();
        }
    );
    assert_eq!(ack.unwrap_err(), "写入失败");
    assert!(queue
        .always_allow(&item.id, current.revision, false)
        .await
        .is_err());
}

#[tokio::test]
async fn clipped_or_file_preview_can_never_become_a_grant() {
    let queue = Approvals::default();
    for preview in [
        ApprovalPreview {
            truncated: true,
            ..Default::default()
        },
        ApprovalPreview {
            changes: Some("预览".into()),
            ..Default::default()
        },
    ] {
        let (tx, rx) = oneshot::channel();
        let item = queue.create_with_preview(
            "a",
            "测试",
            CMD,
            Some(ApprovalContext {
                reason: "file_write",
                ai_note: None,
                remember_count: 1,
            }),
            tx,
            preview,
        );
        assert_eq!(item.remember_count, 0);
        assert!(queue
            .always_allow(&item.id, item.revision, false)
            .await
            .is_err());
        queue.decide(&item.id, true, item.revision).unwrap();
        assert!(matches!(rx.await, Ok(Reply::Once(true))));
    }
}
