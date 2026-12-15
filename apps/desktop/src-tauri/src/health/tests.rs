use super::*;
use crate::{
    guard::{Guard, GuardRuleScope, GuardRules},
    store::Store,
};
use std::path::Path;

pub(crate) fn fixture() -> (Store, ServerRow, Guard) {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let row = ServerRow {
        id: "fixture".into(),
        name: "测试".into(),
        host: "fixture.invalid".into(),
        port: 22,
        username: "fixture".into(),
        auth_type: "password".into(),
        secret_blob: vec![1, 2],
        group_name: Some("示例组".into()),
        tags: "[]".into(),
        notes: None,
        allow_ai: true,
        created_at: "t".into(),
        updated_at: "t".into(),
        sort_order: 0,
    };
    store.insert(&row).unwrap();
    let guard = Guard::load(&store);
    (store, row, guard)
}

pub(crate) fn reading(at: u64) -> Reading {
    Reading {
        at,
        source: Source::Watch,
        metrics: Metrics {
            disk: Some(89),
            ..Default::default()
        },
        issue: None,
        request_id: None,
    }
}

#[test]
fn fixed_probe_obeys_access_revocation_readonly_strict_groups_and_custom_denials() {
    let (db, mut row, g) = fixture();
    assert!(g.check_health(&db, &row.id).is_err());
    g.set_ai_enabled(&db, true).unwrap();
    assert!(g.check_health(&db, &row.id).is_ok());
    assert!(g.check_health(&db, "missing").is_err());
    let mut rules = GuardRules {
        readonly: true,
        ..Default::default()
    };
    g.set_rules(&db, rules.clone(), GuardRuleScope::All)
        .unwrap();
    g.check_health(&db, &row.id).unwrap();
    rules.strict_groups.push("示例组".into());
    g.set_rules(&db, rules.clone(), GuardRuleScope::All)
        .unwrap();
    assert!(g.check_health(&db, &row.id).is_err());
    rules.strict_groups.clear();
    rules.deny.push("/proc/loadavg".into());
    g.set_rules(&db, rules, GuardRuleScope::All).unwrap();
    assert!(g.check_health(&db, &row.id).is_err());
    g.set_rules(&db, GuardRules::default(), GuardRuleScope::All)
        .unwrap();
    row.allow_ai = false;
    db.update(&row).unwrap();
    assert!(g.check_health(&db, &row.id).is_err());
}

#[test]
fn watches_are_opt_in_bounded_and_cannot_follow_replaced_assets() {
    let (db, mut row, _) = fixture();
    let id = &row.id;
    let rev = ops::asset_revision(&row);
    assert!(db.watches().unwrap().is_empty());
    let selected = vec![(id.clone(), rev.clone())];
    db.save_watches(&selected, 5).unwrap();
    let watch = db.watches().unwrap().pop().unwrap();
    assert!(watch.due(0));
    db.save_watches(&selected, 15).unwrap();
    assert!(!db.watch_active(id, &watch.ticket).unwrap());
    assert!(db
        .record_health(id, &rev, Some(&watch.ticket), &reading(1))
        .is_err());
    let ticket = db.watches().unwrap().pop().unwrap().ticket;
    for at in 1..=50 {
        db.record_health(id, &rev, Some(&ticket), &reading(at))
            .unwrap();
    }
    let history = db.health_history(id).unwrap();
    assert_eq!(history.len(), 48);
    assert_eq!(history[0].1.at, 3);
    let watch = db.watches().unwrap().pop().unwrap();
    assert!(!watch.due(50 + 899_999));
    assert!(watch.due(50 + 900_000));
    db.apply_layout(&[(id.clone(), row.group_name.clone(), 9)])
        .unwrap();
    assert!(db.watch_active(id, &ticket).unwrap());
    row.secret_blob = vec![99];
    db.update(&row).unwrap();
    assert!(db.watches().unwrap().is_empty());
    assert!(db.health_history(id).unwrap().is_empty());
    assert!(db.save_watches(&selected, 5).is_err());
    assert!(db.record_health(id, &rev, None, &reading(99)).is_err());
}

#[test]
fn reset_restore_and_delete_remove_watch_and_history() {
    let (db, row, _) = fixture();
    let rev = ops::asset_revision(&row);
    for action in ["覆盖", "删除", "重置"] {
        if db.get(&row.id).unwrap().is_none() {
            db.insert(&row).unwrap();
        }
        db.save_watches(&[(row.id.clone(), rev.clone())], 30)
            .unwrap();
        db.record_health(&row.id, &rev, None, &reading(42)).unwrap();
        match action {
            "覆盖" => db
                .restore_servers(std::slice::from_ref(&row), true)
                .unwrap(),
            "删除" => {
                db.delete(&row.id).unwrap();
            }
            _ => db.wipe_all().unwrap(),
        }
        assert!(db.watches().unwrap().is_empty());
        assert!(db.health_history(&row.id).unwrap().is_empty());
    }
}
