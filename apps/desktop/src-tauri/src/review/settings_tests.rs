use super::*;

#[test]
fn short_saved_key_does_not_block_saving_config() {
    // 存量 Key="1" 时，BaseUrl 里的 "127.0.0.1" 与它重合；
    // 早期实现用裸子串判定，把保存挡死，连「清除密钥」都绕不过去。
    let cfg = ReviewConfig {
        base_url: "http://127.0.0.1:11434/v1".into(),
        model: "openbmb/minicpm5-2b:latest".into(),
        ..ReviewConfig::default()
    };
    assert!(check_config_key(&cfg, "1").is_ok());
    // 长凭据误填进 BaseUrl 仍要拦截。
    assert!(check_config_key(&cfg, "sk-abcdef123456").is_ok());
    let leaked = ReviewConfig {
        base_url: "https://api.example.com/v1/sk-abcdef123456".into(),
        ..cfg.clone()
    };
    assert!(check_config_key(&leaked, "sk-abcdef123456").is_err());
    let model_leak = ReviewConfig {
        model: "sk-abcdef123456".into(),
        ..cfg
    };
    assert!(check_config_key(&model_leak, "sk-abcdef123456").is_err());
}

#[test]
fn from_input_rejects_short_keys() {
    // 单字符 Key 曾把展示文本里的所有 "1" 全局打码（"10:02" → "[REDACTED]0:02"）。
    assert!(KeyUpdate::from_input(Some("1"), false).is_err());
    assert!(KeyUpdate::from_input(Some("  1234567  "), false).is_err());
    assert!(matches!(
        KeyUpdate::from_input(Some("12345678"), false),
        Ok(KeyUpdate::Replace("12345678"))
    ));
    // 非空输入 + 清除仍然互斥；空白输入视同未填。
    assert!(KeyUpdate::from_input(Some("1"), true).is_err());
    assert!(matches!(
        KeyUpdate::from_input(Some("  "), false),
        Ok(KeyUpdate::Keep)
    ));
    assert!(matches!(
        KeyUpdate::from_input(None, true),
        Ok(KeyUpdate::Clear)
    ));
}

#[test]
fn saving_config_survives_legacy_short_key() {
    // 旧版本曾允许把单字符 Key 存进库里；它与 "127.0.0.1" 重合，
    // 早期实现用裸子串判定，把保存挡死，连「清除密钥」都绕不过去。
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    let dek = [9; 32];
    let blob = config::encode_key_blob(&dek, "1").unwrap();
    store.set_meta(config::META_KEY_BLOB, &blob).unwrap();
    let cfg = ReviewConfig {
        base_url: "http://127.0.0.1:11434/v1".into(),
        model: "openbmb/minicpm5-2b:latest".into(),
        ..ReviewConfig::default()
    };
    let reviewer = Reviewer::load(&store);
    // 保留旧 Key 也能保存成功。
    reviewer
        .set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep)
        .unwrap();
    // 显式清除旧 Key 同样能保存成功。
    reviewer
        .set_config(&store, &vault, cfg.clone(), KeyUpdate::Clear)
        .unwrap();
    assert!(!config::has_key(&store));
    assert_eq!(config::load_config(&store).unwrap(), cfg);
}

#[test]
fn endpoint_change_clears_legacy_key_without_replacement() {
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    let mut cfg = ReviewConfig {
        base_url: "https://first.example.invalid/v1".into(),
        ..ReviewConfig::default()
    };
    config::save_config(&store, &cfg, Some("fixture-blob")).unwrap();
    let reviewer = Reviewer::load(&store);
    reviewer
        .set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep)
        .unwrap();
    assert!(config::has_key(&store));
    cfg.base_url = "https://second.example.invalid/v1".into();
    reviewer
        .set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep)
        .unwrap();
    assert!(!config::has_key(&store));
    assert_eq!(config::load_config(&store).unwrap(), cfg);
}

#[test]
fn protocol_change_does_not_reuse_saved_key() {
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    let mut cfg = ReviewConfig {
        base_url: "https://provider.example.invalid/v1".into(),
        model: "fixture-model".into(),
        ..ReviewConfig::default()
    };
    config::save_config(&store, &cfg, Some("fixture-blob")).unwrap();
    let reviewer = Reviewer::load(&store);
    cfg.protocol = config::Protocol::Anthropic;
    let error = Reviewer::resolve_key(&store, &vault, &reviewer.config(), &cfg, KeyUpdate::Keep)
        .unwrap_err();
    assert_eq!(error, "远端审查服务需要配置 API Key");
    cfg.enabled = true;
    assert!(reviewer
        .set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep)
        .is_err());
    assert!(config::has_key(&store));
    cfg.enabled = false;
    reviewer
        .set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep)
        .unwrap();
    assert!(!config::has_key(&store));
    cfg.base_url = "http://127.0.0.1:11434/v1".into();
    cfg.enabled = true;
    reviewer
        .set_config(&store, &vault, cfg.clone(), KeyUpdate::Keep)
        .unwrap();
    assert_eq!(reviewer.config(), cfg);
}

#[test]
fn invalid_stored_settings_require_explicit_recovery() {
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    assert_eq!(
        config::load_config(&store).unwrap(),
        ReviewConfig::default()
    );
    for invalid in ["{", "{}", r#"{"enabled":true}"#] {
        store.set_meta(config::META_CONFIG, invalid).unwrap();
        let reviewer = Reviewer::load(&store);
        assert!(reviewer.load_error().is_some());
        assert!(reviewer.info(&store, &vault).load_error.is_some());
        reviewer
            .set_config(&store, &vault, ReviewConfig::default(), KeyUpdate::Keep)
            .unwrap();
        assert!(reviewer.load_error().is_none());
        assert!(Reviewer::load(&store).load_error().is_none());
    }
}

#[test]
fn explicit_key_removal_obeys_service_requirements() {
    let path = std::path::Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::open(std::path::Path::new("."), path).unwrap();
    let mut cfg = ReviewConfig {
        enabled: true,
        base_url: "https://remote.example.invalid/v1".into(),
        model: "fixture".into(),
        ..ReviewConfig::default()
    };
    config::save_config(&store, &cfg, Some("fixture-blob")).unwrap();
    let reviewer = Reviewer::load(&store);
    let clear = KeyUpdate::from_input(None, true).unwrap();
    assert!(KeyUpdate::from_input(Some("fixture"), true).is_err());
    assert!(reviewer
        .set_config(&store, &vault, cfg.clone(), clear)
        .is_err());
    assert!(config::has_key(&store));
    cfg.base_url = "http://127.0.0.1:11434/v1".into();
    config::save_config(&store, &cfg, None).unwrap();
    let reviewer = Reviewer::load(&store);
    reviewer
        .set_config(&store, &vault, cfg.clone(), clear)
        .unwrap();
    assert!(!config::has_key(&store));
    let reloaded = Reviewer::load(&store);
    let (saved, _, key) = reloaded.request_settings(&store, &vault);
    assert_eq!(saved, cfg);
    assert!(key.unwrap().is_none());
}

#[test]
fn duplicate_configuration_fields_cannot_silently_disable_review() {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    for invalid in [
        r#"{"enabled":true,"enabled":false}"#,
        r#"{"enabled":false,"maxTokens":512,"maxTokens":1024}"#,
        r#"{"enabled":false,"lowRiskManualApproval":true,"low_risk_manual_approval":false}"#,
    ] {
        store.set_meta(config::META_CONFIG, invalid).unwrap();
        assert!(Reviewer::load(&store).load_error().is_some());
    }
}

#[test]
fn disabling_low_risk_approval_requires_current_consent() {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([7; 32]);
    let guard = crate::guard::Guard::load(&store);
    let reviewer = Reviewer::load(&store);
    let save = |cfg: ReviewConfig, acknowledged| {
        reviewer.save_draft(
            &store,
            &vault,
            &guard,
            cfg,
            KeyUpdate::Keep,
            SaveOptions {
                saved_action: None,
                low_risk_acknowledged: acknowledged,
                ..Default::default()
            },
        )
    };
    let mut cfg = ReviewConfig {
        enabled: true,
        model: "fixture".into(),
        base_url: "http://127.0.0.1:11434/v1".into(),
        low_risk_manual_approval: false,
        ..Default::default()
    };
    let generation = || reviewer.request_settings(&store, &vault).1;
    let initial = generation();
    assert!(!reviewer.low_risk_authorized(initial));
    assert!(save(cfg.clone(), false).unwrap_err().contains("免责声明"));
    assert_eq!(generation(), initial);
    assert!(reviewer.config().low_risk_manual_approval);
    assert!(store.get_meta(config::META_CONFIG).unwrap().is_none());

    assert_eq!(save(cfg.clone(), true).unwrap(), cfg);
    let first_consent = generation();
    assert!(first_consent > initial);
    assert!(reviewer.low_risk_authorized(first_consent));
    let info = Reviewer::load(&store).info(&store, &vault);
    let wire = serde_json::to_value(info).unwrap();
    assert_eq!(wire["lowRiskManualApproval"], false);
    assert!(wire.get("lowRiskAcknowledged").is_none());
    cfg.timeout_ms += 100;
    save(cfg.clone(), false).unwrap();
    assert!(!reviewer.low_risk_authorized(first_consent));
    assert!(reviewer.low_risk_authorized(generation()));
    assert_eq!(config::load_config(&store).unwrap(), cfg);

    // 暂停后重新启用也需确认，普通编辑、恢复人工审批则始终可用。
    cfg.enabled = false;
    save(cfg.clone(), false).unwrap();
    assert!(!reviewer.low_risk_authorized(generation()));
    cfg.enabled = true;
    assert!(save(cfg.clone(), false).is_err());
    assert!(!Reviewer::load(&store).config().enabled);
    save(cfg.clone(), true).unwrap();
    let reenabled = generation();
    assert!(reviewer.low_risk_authorized(reenabled));
    let stale = cfg.clone();
    cfg.low_risk_manual_approval = true;
    save(cfg.clone(), false).unwrap();
    assert!(!reviewer.low_risk_authorized(reenabled));
    assert!(!reviewer.low_risk_authorized(generation()));
    assert!(save(stale, false).is_err());
    assert_eq!(reviewer.config(), cfg);
    assert_eq!(config::load_config(&store).unwrap(), cfg);
}

#[test]
fn disabled_recovery_preserves_hidden_settings_and_cannot_clear_a_healthy_key() {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([7; 32]);
    let guard = crate::guard::Guard::load(&store);
    let mut saved = ReviewConfig {
        enabled: true,
        base_url: "https://review.example.invalid/v1".into(),
        model: "fixture".into(),
        system_prompt: "仅供回归试验的提示词".into(),
        timeout_ms: 4500,
        max_tokens: 128,
        retry_truncated: false,
        low_risk_manual_approval: false,
        ..Default::default()
    };
    config::save_config(&store, &saved, Some("unreadable")).unwrap();
    let reviewer = Reviewer::load(&store);
    let info = reviewer.info(&store, &vault);
    assert!(info.key_unreadable && info.base_url.is_empty() && info.prompt_version.is_empty());
    let mut hidden: ReviewConfig =
        serde_json::from_value(serde_json::to_value(info).unwrap()).unwrap();
    hidden.enabled = false;
    hidden.low_risk_manual_approval = true;
    assert!(hidden.validate().is_err());
    let clear = || {
        reviewer.save_draft(
            &store,
            &vault,
            &guard,
            hidden.clone(),
            KeyUpdate::Clear,
            SaveOptions {
                saved_action: Some(SavedAction::ClearUnreadable),
                ..Default::default()
            },
        )
    };
    assert!(clear().is_err(), "启用中不允许清除");
    reviewer
        .save_draft(
            &store,
            &vault,
            &guard,
            hidden.clone(),
            KeyUpdate::Keep,
            SaveOptions {
                saved_action: Some(SavedAction::Disable),
                ..Default::default()
            },
        )
        .unwrap();
    saved.enabled = false;
    assert_eq!(config::load_config(&store).unwrap(), saved);
    assert!(config::has_key(&store));
    clear().unwrap();
    assert!(!config::has_key(&store));
    assert_eq!(
        reviewer.info(&store, &vault).system_prompt,
        saved.system_prompt
    );
    assert_eq!(config::load_config(&store).unwrap(), saved);

    reviewer
        .save_draft(
            &store,
            &vault,
            &guard,
            saved.clone(),
            KeyUpdate::Replace("fixture-healthy-key"),
            SaveOptions::default(),
        )
        .unwrap();
    assert!(clear().is_err(), "过期的清除操作不能误删新密钥");
    assert!(config::has_key(&store));
    assert_eq!(Reviewer::load(&store).config(), saved);
}

#[tokio::test]
async fn public_configuration_is_checked_before_saving_or_sending() {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([7; 32]);
    let guard = crate::guard::Guard::load(&store);
    let reviewer = Reviewer::load(&store);
    let value = "password=fixture-sensitive-value";
    let clean = ReviewConfig {
        enabled: true,
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "fixture".into(),
        ..Default::default()
    };
    let mut unsafe_prompt = "a".repeat(config::SYSTEM_PROMPT_MAX_BYTES);
    unsafe_prompt.push_str(&format!(" {value}"));
    for cfg in [
        ReviewConfig {
            model: value.into(),
            ..clean.clone()
        },
        ReviewConfig {
            base_url: format!("{}/{value}", clean.base_url),
            ..clean.clone()
        },
        ReviewConfig {
            system_prompt: value.into(),
            ..clean.clone()
        },
        ReviewConfig {
            prompt_version: value.into(),
            ..clean.clone()
        },
        ReviewConfig {
            system_prompt: unsafe_prompt,
            ..clean.clone()
        },
    ] {
        let err = reviewer
            .save_draft(
                &store,
                &vault,
                &guard,
                cfg.clone(),
                KeyUpdate::Keep,
                SaveOptions::default(),
            )
            .unwrap_err();
        assert!(!err.contains("fixture-sensitive-value"));
        assert!(store.get_meta(config::META_CONFIG).unwrap().is_none());
        let probe = reviewer
            .test_draft(&store, &vault, &guard, cfg, KeyUpdate::Keep, None)
            .await
            .unwrap();
        assert_eq!(probe.error_code, "credential_input");
        assert_eq!(probe.attempts, 0);
        assert!(!serde_json::to_string(&probe)
            .unwrap()
            .contains("fixture-sensitive-value"));
    }
}

#[test]
fn danger_only_requires_explicit_acknowledgement_and_resets_on_reenable() {
    let store = Store::open(std::path::Path::new(":memory:")).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([7; 32]);
    let guard = crate::guard::Guard::load(&store);
    let reviewer = Reviewer::load(&store);
    let mut cfg = ReviewConfig {
        enabled: true,
        base_url: "http://127.0.0.1:11434/v1".into(),
        model: "fixture".into(),
        approval_threshold: Some(config::ApprovalThreshold::DangerousOnly),
        low_risk_manual_approval: false,
        ..Default::default()
    };
    let save = |cfg: ReviewConfig, ack: bool| {
        reviewer.save_draft(
            &store,
            &vault,
            &guard,
            cfg,
            KeyUpdate::Keep,
            SaveOptions {
                danger_only_acknowledged: ack,
                ..Default::default()
            },
        )
    };
    let generation = || reviewer.approval_snapshot().0;
    assert!(save(cfg.clone(), false).is_err(), "首次开启仅高危模式必须确认");
    save(cfg.clone(), true).unwrap();
    let active_gen = generation();
    assert!(reviewer.danger_only_authorized(active_gen));
    assert_eq!(
        reviewer.config().effective_threshold(),
        config::ApprovalThreshold::DangerousOnly
    );
    // 禁用再重新启用需重新确认
    cfg.enabled = false;
    save(cfg.clone(), false).unwrap();
    assert!(!reviewer.danger_only_authorized(active_gen));
    cfg.enabled = true;
    assert!(save(cfg.clone(), false).is_err(), "重新启用时必须重新确认");
    save(cfg.clone(), true).unwrap();
    assert!(reviewer.danger_only_authorized(generation()));
}
