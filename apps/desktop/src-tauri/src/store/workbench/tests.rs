use crate::{
    health::{
        tests::{fixture, reading},
        Metrics,
    },
    ops,
    workbench::{
        incident::{clusters, memory, Cause, Lesson, Symptom, Transition, Treatment},
        topology::{Availability, Check, Definition, Graph, UnitState},
    },
};

#[test]
fn old_baselines_are_replayed_once_and_metadata_edits_keep_history() {
    let (db, mut row, _) = fixture();
    let rev = ops::asset_revision(&row);
    let dek = [7u8; 32];
    db.save_watches(&[(row.id.clone(), rev.clone())], 5)
        .unwrap();
    let ticket = db.watches().unwrap()[0].ticket.clone();
    db.set_duty(Some(&ticket), None).unwrap();
    db.save_service(&dek, 0, &rev, None, definition(&row.id, 9050))
        .unwrap();
    for at in 1..=3 {
        db.record_health(&row.id, &rev, None, &reading(at)).unwrap();
    }
    {
        let mut conn = db.lock().unwrap();
        conn.execute_batch(
            "DELETE FROM desk_cases; DELETE FROM desk_meta;
            DROP TRIGGER health_on_change;
            CREATE TRIGGER health_on_change AFTER UPDATE ON servers
            WHEN OLD.updated_at IS NOT NEW.updated_at BEGIN DELETE FROM health_watch; END;",
        )
        .unwrap();
        super::install(&mut conn).unwrap();
        super::install(&mut conn).unwrap();
    }
    let events = db.incidents(&row.id).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].observations, 3);
    row.notes = Some("仅调整备注".into());
    row.tags = "[\"观察\"]".to_string();
    row.updated_at = "new".into();
    db.update(&row).unwrap();
    assert!(db.duty().unwrap().is_some());
    assert!(db.watch_active(&row.id, &ticket).unwrap());
    assert_eq!(db.incidents(&row.id).unwrap()[0].id, events[0].id);
    assert_eq!(db.services(&dek).unwrap().1.len(), 1);
    assert!(db.record_health(&row.id, &rev, None, &reading(4)).is_err());
    row.host = "changed.invalid".into();
    db.update(&row).unwrap();
    assert!(db.duty().unwrap().is_none());
    assert!(db.services(&dek).unwrap().1.is_empty());
    assert!(db.incidents(&row.id).unwrap().is_empty());
}

#[test]
fn restoring_assets_and_resetting_never_inherit_service_permissions() {
    let (db, row, _) = fixture();
    let rev = ops::asset_revision(&row);
    let dek = [4u8; 32];
    for reset in [false, true] {
        db.save_watches(&[(row.id.clone(), rev.clone())], 15)
            .unwrap();
        let ticket = db.watches().unwrap()[0].ticket.clone();
        db.set_duty(Some(&ticket), Some("provider")).unwrap();
        db.save_service(
            &dek,
            db.topology_version().unwrap(),
            &rev,
            None,
            definition(&row.id, 9050),
        )
        .unwrap();
        db.record_health(&row.id, &rev, None, &reading(7)).unwrap();
        if reset {
            db.wipe_all().unwrap();
        } else {
            db.restore_servers(std::slice::from_ref(&row), true)
                .unwrap();
        }
        assert!(db.duty().unwrap().is_none());
        assert!(db.watches().unwrap().is_empty());
        assert!(db.services(&dek).unwrap().1.is_empty());
        assert!(db.incidents(&row.id).unwrap().is_empty());
    }
}

fn definition(host: &str, n: u16) -> Definition {
    Definition {
        server_id: host.to_owned(),
        application: "样本项目".into(),
        label: format!("应用{n}"),
        unit: format!("sd-demo{n}.service"),
        port: Some(n),
        allow_recovery: true,
        requires: vec![],
    }
}

#[test]
fn missing_service_checks_are_visible_but_not_counted_as_an_outage() {
    let (db, row, _) = fixture();
    let dek = [3u8; 32];
    let rev = ops::asset_revision(&row);
    db.save_service(&dek, 0, &rev, None, definition(&row.id, 9032))
        .unwrap();
    let binding = db.services(&dek).unwrap().1.remove(0).binding;
    let record = |at, state| {
        let check = Check {
            at,
            state,
            unit: None,
            listening: None,
            restarts: None,
        };
        db.record_service_check(&rev, &binding, &check, None)
            .unwrap()
    };
    assert_eq!(record(1, Availability::Unknown), Some(Transition::Missing));
    assert_eq!(record(2, Availability::Unknown), None);
    let initial = db.incidents(&row.id).unwrap().remove(0);
    assert_eq!(initial.observations, 0);
    assert!(initial.unverified);
    assert_eq!(
        record(3, Availability::Available),
        Some(Transition::Rechecked)
    );
    assert!(db
        .annotate_incident(
            &row.id,
            &initial.id,
            Some(Lesson {
                cause: Cause::Traffic,
                treatment: Treatment::Capacity
            })
        )
        .is_err());
    assert_eq!(record(4, Availability::Unknown), Some(Transition::Missing));
    let current = db.incidents(&row.id).unwrap().remove(0);
    db.annotate_incident(&row.id, &current.id, None).unwrap();
    assert_eq!(record(5, Availability::Stopped), Some(Transition::Detected));
    let all = db.incidents(&row.id).unwrap();
    assert!(all[0].acknowledged_at.is_none());
    assert_eq!(memory(&all, &all[0]).previous, 0);
    assert_eq!(record(6, Availability::Unknown), Some(Transition::Missing));
    assert_eq!(
        record(7, Availability::Available),
        Some(Transition::Recovered)
    );
    assert_eq!(record(8, Availability::Stopped), Some(Transition::Detected));
    let all = db.incidents(&row.id).unwrap();
    assert_eq!(memory(&all, &all[0]).previous, 1);
}

#[test]
fn interrupted_evidence_cannot_close_or_relabel_a_problem() {
    let (db, row, _) = fixture();
    let (id, rev) = (&row.id, ops::asset_revision(&row));
    let collect = |at, disk| {
        let mut data = reading(at);
        data.metrics = Metrics {
            disk,
            ..Default::default()
        };
        data.request_id = Some(format!("test-{at}"));
        db.record_health(id, &rev, None, &data).unwrap();
    };
    let list = || {
        db.incidents(id)
            .unwrap()
            .into_iter()
            .filter(|i| i.symptom == Symptom::Disk)
            .collect::<Vec<_>>()
    };
    collect(1, Some(81));
    collect(2, Some(90));
    let old = list().pop().unwrap();
    let label = Lesson {
        cause: Cause::Traffic,
        treatment: Treatment::Capacity,
    };
    assert_eq!(old.observations, 2);
    assert_eq!(old.events.len(), 1);
    assert_eq!(db.attention_counts().unwrap(), vec![(row.id.clone(), 1)]);
    assert!(db.annotate_incident(id, &old.id, Some(label)).is_err());
    db.annotate_incident(id, &old.id, None).unwrap();
    assert!(db.attention_counts().unwrap().is_empty());
    collect(3, None);
    collect(4, None);
    let current = &list()[0];
    assert!(current.is_open() && current.unverified && current.acknowledged_at.is_some());
    assert_eq!(current.events.last().unwrap().kind, Transition::Missing);
    assert_eq!(current.events.len(), 3);
    collect(5, Some(96));
    assert!(list()[0].acknowledged_at.is_none());
    assert_eq!(db.attention_counts().unwrap(), vec![(row.id.clone(), 1)]);
    collect(6, Some(68));
    assert!(db.attention_counts().unwrap().is_empty());
    collect(7, Some(83));
    assert!(db.annotate_incident(id, &old.id, None).is_err());
    db.annotate_incident(id, &old.id, Some(label)).unwrap();
    let cases = list();
    assert_eq!(cases.len(), 2);
    assert_eq!(cases[1].peak, Some(96));
    assert_eq!(cases[1].resolved_at, Some(6));
    let recurrent = memory(&cases, &cases[0]);
    assert_eq!(recurrent.previous, 1);
    assert_eq!(recurrent.last_lesson, Some(label));
    let mut peers = cases.clone();
    peers[0].server_id = "peer".into();
    peers[0].started_at += 40;
    peers[0].last_at += 40;
    peers.extend(cases.clone());
    assert_eq!(clusters(&peers, 50).len(), 1);
    assert!(clusters(&peers, 900_008).is_empty());
    peers[0].unverified = true;
    assert!(clusters(&peers, 50).is_empty());
    for n in 8..=200 {
        collect(n, Some(if n % 2 == 0 { 38 } else { 98 }));
    }
    assert!(db.incidents(id).unwrap().len() <= 81);
}

#[test]
fn topology_is_encrypted_revision_bound_acyclic_and_isolated() {
    let (db, mut row, _) = fixture();
    let (id, rev) = (&row.id, ops::asset_revision(&row));
    let dek = [5u8; 32];
    let one = definition(id, 9078);
    let a = db.save_service(&dek, 0, &rev, None, one.clone()).unwrap();
    assert!(db.services(&[8; 32]).is_err());
    let cipher: Vec<u8> = db
        .lock()
        .unwrap()
        .query_row("SELECT body FROM desk_services", [], |r| r.get(0))
        .unwrap();
    assert!(!String::from_utf8_lossy(&cipher).contains("sd-demo"));
    assert!(db
        .save_service(&dek, 0, &rev, None, definition(id, 9079))
        .is_err());
    assert!(db.save_service(&dek, 1, &rev, None, one.clone()).is_err());
    let mut two = definition(id, 9079);
    two.requires = vec![a.clone()];
    let b = db.save_service(&dek, 1, &rev, None, two).unwrap();
    let mut looped = one.clone();
    looped.requires = vec![b.clone()];
    assert!(db
        .save_service(&dek, 2, &rev, Some(a.clone()), looped)
        .is_err());
    let binding = db.services(&dek).unwrap().1[0].binding.clone();
    let mut check = Check {
        at: 1,
        state: Availability::Stopped,
        unit: Some(UnitState::Inactive),
        listening: Some(false),
        restarts: Some(0),
    };
    assert_eq!(
        db.record_service_check(&rev, &binding, &check, None)
            .unwrap(),
        Some(Transition::Detected)
    );
    let services = db.services(&dek).unwrap().1;
    let graph = Graph::new(&services);
    assert_eq!(
        graph.relation(&services[1], 2).upstream_alerts,
        vec![a.clone()]
    );
    assert_eq!(graph.relation(&services[0], 2).affected, vec![b.clone()]);
    assert!(graph.relation(&services[1], 999_991).uncertain);
    assert!(
        Graph::new(&services[1..])
            .relation(&services[1], 3)
            .uncertain
    );
    assert!(
        Graph::new(&services[1..])
            .relation(&services[1], 3)
            .unavailable_dependencies
    );
    assert!(
        !graph
            .relation(&services[1], 999_991)
            .unavailable_dependencies
    );
    check.at = 0;
    assert!(db
        .record_service_check(&rev, &binding, &check, None)
        .is_err());
    let mut edited = one;
    edited.port = Some(9080);
    db.save_service(&dek, 2, &rev, Some(a.clone()), edited)
        .unwrap();
    assert!(db
        .record_service_check(&rev, &binding, &check, None)
        .is_err());
    assert!(db.incidents(id).unwrap().is_empty());
    assert!(db.remove_service(&a, "unrelated", 3).is_err());
    db.remove_service(&a, id, 3).unwrap();
    row.allow_ai = false;
    db.update(&row).unwrap();
    assert!(db.services(&dek).unwrap().1.is_empty());
}

#[test]
fn a_service_watch_is_not_an_unrestricted_command() {
    for bad in [
        "",
        "-x.service",
        "*.service",
        "a@b.service",
        "a.service\n",
        "a a.service",
        "../app.service",
        "a;id.service",
        "a$(date).service",
        "a.socket",
        "a..service",
        "ssh.service",
        "systemd-networkd.service",
        "firewalld.service",
        "Docker.service",
    ] {
        let mut def = definition("a", 1);
        def.unit = bad.to_owned();
        assert!(def.validate().is_err(), "{bad:?}");
    }
    let mut def = definition("a", 80);
    def.port = None;
    assert!(def.validate().is_err());
    def.allow_recovery = false;
    assert!(def.validate().is_ok());
}
