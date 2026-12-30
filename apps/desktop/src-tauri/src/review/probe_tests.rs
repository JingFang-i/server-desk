use super::*;
use serde_json::json;
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[tokio::test]
async fn concurrent_equivalent_reviews_share_only_valid_cacheable_results() {
    for (ttl, risk, expected_calls) in [(60, "low", 1), (0, "low", 2), (60, "high", 2)] {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let reviewer = Reviewer::load(&store);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let ttl = Duration::from_secs(ttl);
        let key = [1; 32];
        let attempt = || async {
            let _admission = reviewer.permit_for(key, !ttl.is_zero()).await;
            if let Some(hit) = reviewer.cache_get(&key, ttl) {
                return hit;
            }
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tokio::task::yield_now().await;
            let result = verdict::parse(&json!({
                "verdict": "allow", "risk": risk, "reason": "只读", "categories": []
            }).to_string());
            let review = result.unwrap();
            let mut report = Report::valid(review);
            if report.ai.as_ref().unwrap().format_issue {
                report.status = Status::Degraded("format");
            }
            reviewer.cache_valid(key, ttl, 0, &report);
            report.ai.unwrap()
        };
        let (first, second) = tokio::join!(attempt(), attempt());
        assert_eq!(calls.into_inner(), expected_calls);
        assert_eq!(usize::from(first.cached) + usize::from(second.cached), 2 - expected_calls);
        assert_eq!(reviewer.in_flight.lock().unwrap().len(), 0);
    }
}

#[tokio::test]
async fn cancelled_leader_wakes_followers_and_other_keys_run_concurrently() {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let reviewer = Arc::new(Reviewer::load(&store));
    let key = [5; 32];
    let (started, ready) = tokio::sync::oneshot::channel();
    let leader = {
        let reviewer = reviewer.clone();
        tokio::spawn(async move {
            let _admission = reviewer.permit_for(key, true).await;
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        })
    };
    ready.await.unwrap();
    let follower = reviewer.permit_for(key, true);
    tokio::pin!(follower);
    tokio::select! {
        biased;
        _ = &mut follower => panic!("同一 Key 的请求应等待首个审查"),
        _ = tokio::task::yield_now() => {}
    }
    assert_eq!(reviewer.sem.available_permits(), REVIEW_CONCURRENCY - 1);
    let other = tokio::time::timeout(Duration::from_secs(1), reviewer.permit_for([6; 32], true)).await.unwrap();
    assert_eq!(reviewer.in_flight.lock().unwrap().len(), 2);
    leader.abort();
    assert!(leader.await.unwrap_err().is_cancelled());
    let next = tokio::time::timeout(Duration::from_secs(1), follower).await.unwrap();
    drop((next, other));
    assert!(reviewer.in_flight.lock().unwrap().is_empty());
    assert_eq!(reviewer.sem.available_permits(), REVIEW_CONCURRENCY);
}

#[test]
fn key_conflict_identifies_the_field_without_echoing_its_value() {
    let mut cfg = ReviewConfig {
        base_url: "https://fixture.example.invalid/v1".into(),
        model: "fixture-model".into(),
        prompt_version: "fixture-version".into(),
        ..ReviewConfig::default()
    };
    for (key, field) in [
        ("fixture.example", "BaseUrl"),
        ("fixture-model", "模型名称"),
        ("fixture-version", "提示词版本"),
        ("categories", "内置系统提示词"),
    ] {
        let error = check_config_key(&cfg, key).unwrap_err();
        assert!(error.contains(field));
        assert!(!error.contains(key));
    }
    cfg.system_prompt = "自定义内容 fixture-private".into();
    let error = check_config_key(&cfg, "fixture-private").unwrap_err();
    assert!(error.contains("自定义系统提示词") && !error.contains("fixture-private"));
    assert!(check_config_key(&cfg, "uptime").is_ok());
}

#[tokio::test]
async fn replacing_draft_key_keeps_saved_key_out_of_samples_and_settings() {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([9; 32]);
    let guard = crate::guard::Guard::load(&store);
    let reviewer = Reviewer::load(&store);
    let cfg = ReviewConfig {
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "fixture".into(),
        ..ReviewConfig::default()
    };
    let saved = "fixture-key-old";
    let replacement = "fixture-key-new";
    reviewer.set_config(&store, &vault, cfg.clone(), KeyUpdate::Replace(saved)).unwrap();
    let sample = format!("echo {saved}");
    let result = reviewer.test_draft(&store, &vault, &guard, cfg.clone(), KeyUpdate::Replace(replacement), Some(&sample)).await.unwrap();
    assert_eq!(result.ai_verdict, "skipped");
    assert_eq!(result.final_verdict, "approval");
    assert!(!result.response_received);
    let mut exposed = cfg;
    exposed.system_prompt = saved.into();
    assert!(reviewer.set_config(&store, &vault, exposed.clone(), KeyUpdate::Replace(replacement)).is_err());
    let info = ReviewInfo::of(&store, &vault, &exposed, None);
    assert!(!info.system_prompt.contains(saved));
    vault.lock();
    let info = ReviewInfo::of(&store, &vault, &exposed, None);
    assert!(info.key_unreadable && info.load_error.is_none() && info.system_prompt.is_empty());
}

#[test]
fn corrupt_key_preserves_the_configured_failure_policy_in_settings() {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([9; 32]);
    let cfg = ReviewConfig {
        enabled: true,
        base_url: "https://review.example.invalid/v1".into(),
        model: "fixture".into(),
        failure_policy: config::FailurePolicy::Allow,
        ..ReviewConfig::default()
    };
    store.set_meta(config::META_CONFIG, &serde_json::to_string(&cfg).unwrap()).unwrap();
    store.set_meta(config::META_KEY_BLOB, "invalid").unwrap();
    let info = Reviewer::load(&store).info(&store, &vault);
    assert!(info.enabled && info.key_unreadable && info.load_error.is_none());
    assert_eq!(info.failure_policy, config::FailurePolicy::Allow);
    assert!(info.base_url.is_empty());
}

/// 接收一条审查请求，返回指定的模拟响应，同时保留请求供断言。
async fn mock_provider(
    response: serde_json::Value,
) -> (String, tokio::task::JoinHandle<(String, serde_json::Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (mut stream, headers, request) = read_request(stream).await;
        let body = response.to_string();
        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        stream.write_all(reply.as_bytes()).await.unwrap();
        (headers, request)
    });
    (base_url, task)
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn low_risk_draft_simulates_command_policy_without_authorizing_execution() {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([9; 32]);
    let reviewer = Reviewer::load(&store);
    let guard = crate::guard::Guard::load(&store);
    let review = json!({"verdict":"review","risk":"low","reason":"建议复核","categories":[]});
    for (manual, sample, expected) in [
        (true, Some("df -h /"), "approval"),
        (false, Some("df -h /"), "allow"),
        (false, Some("systemctl restart demo"), "approval"),
        (false, Some("uptime > result"), "approval"),
        (false, None, "approval"),
    ] {
        let (base_url, request) = mock_provider(json!({
            "choices": [{"finish_reason":"stop","message":{"content":review.to_string()}}]
        })).await;
        let draft = ReviewConfig {
            enabled: false,
            low_risk_manual_approval: manual,
            base_url,
            model: "fixture".into(),
            ..Default::default()
        };
        let result = reviewer.test_draft(&store, &vault, &guard, draft, KeyUpdate::Keep, sample)
            .await.unwrap();
        assert_eq!(result.ai_verdict, "review");
        assert_eq!(result.final_verdict, expected);
        assert_eq!(result.reason.contains("低风险设置"), expected == "allow");
        assert_eq!(result.ok, sample.is_some());
        request.await.unwrap();
    }
    assert!(reviewer.config().low_risk_manual_approval);
    assert!(!reviewer.config().enabled);
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn draft_probe_uses_live_settings_and_isolates_runtime_state() {
    let path = Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([9; 32]);
    let reviewer = Reviewer::load(&store);
    let guard = crate::guard::Guard::load(&store);
    for _ in 0..breaker::THRESHOLD {
        reviewer.breaker.admit().unwrap().finish(false);
    }
    let allow = json!({"verdict": "allow", "risk": "low", "reason": "只读检查", "categories": []});
    let (base_url, request) = mock_provider(json!({
        "model": "fixture-model", "choices": [{"finish_reason":"stop", "message": {"content": allow.to_string()}}]
    }))
    .await;
    let mut draft = ReviewConfig {
        base_url,
        model: "fixture-model".into(),
        system_prompt: "测试草稿提示词".into(),
        ..ReviewConfig::default()
    };
    let result = reviewer
        .test_draft(&store, &vault, &guard, draft.clone(), KeyUpdate::Keep, None)
        .await
        .unwrap();
    assert!(result.ok, "{}", result.error);
    let (headers, body) = request.await.unwrap();
    assert!(headers.starts_with("POST /v1/chat/completions "));
    assert!(!headers.to_ascii_lowercase().contains("authorization:"));
    assert_eq!(body["messages"][0]["content"], draft.system_prompt);
    assert!(body["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("<command>\nuptime\n</command>"));

    let key = "review-fixture-key";
    let incomplete = json!({"verdict": "allow", "reason": key});
    let (base_url, request) = mock_provider(json!({
        "model": key, "stop_reason":"end_turn", "content": [{"type": "text", "text": incomplete.to_string()}]
    }))
    .await;
    draft.base_url = base_url;
    draft.protocol = config::Protocol::Anthropic;
    draft.failure_policy = config::FailurePolicy::Allow;
    let result = reviewer
        .test_draft(&store, &vault, &guard, draft, KeyUpdate::Replace(key), None)
        .await
        .unwrap();
    assert!(!result.ok);
    assert!(result.response_received);
    assert_eq!(result.ai_verdict, "error");
    assert_eq!(result.final_verdict, "approval");
    assert!(!result.model.contains(key));
    let (headers, body) = request.await.unwrap();
    assert!(headers.starts_with("POST /v1/messages "));
    assert!(headers
        .lines()
        .any(|line| line == format!("x-api-key: {key}")));
    assert!(!body.to_string().contains(key));
    assert_eq!(reviewer.config(), ReviewConfig::default());
    assert!(reviewer.breaker.is_open());
    assert!(store.recent_reviews(10).unwrap().is_empty());
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn custom_debug_uses_static_rules_and_keeps_samples_out_of_runtime_state() {
    let path = Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([9; 32]);
    let reviewer = Reviewer::load(&store);
    let guard = crate::guard::Guard::load(&store);
    let mut rules = crate::guard::GuardRules::default();
    rules.deny.push("fixture-blocked".into());
    guard.set_rules(&store, rules, crate::guard::GuardRuleScope::Rules).unwrap();
    let reply = json!({"verdict":"review","risk":"medium","reason":"会写入文件","categories":["data"]});
    let (base_url, request) = mock_provider(json!({
        "choices":[{"finish_reason":"stop","message":{"content":reply.to_string()}}]
    })).await;
    let cfg = ReviewConfig {
        base_url, model: "fixture".into(), max_input_bytes: 1024,
        ..ReviewConfig::default()
    };
    let long = "x".repeat(1024);
    for (sample, expected) in [
        ("echo fixture-blocked", "blocked"),
        ("echo fixture-secret", "approval"),
        ("find . -print | mysql -pfixture", "approval"),
        ("find . -print; mysql '-p' 'test fixture'", "approval"),
        ("find . -print; tool \"--token\" 'test fixture'", "approval"),
        ("find . -print; tool --password 'test 'fixture", "approval"),
        ("find . -print; tool --token test\\ fixture", "approval"),
        ("find . -print -name fixture-secret", "approval"),
        ("find . -print | echo password=fixture", "approval"),
        (long.as_str(), "approval"),
    ] {
        let result = reviewer.test_draft(
            &store, &vault, &guard, cfg.clone(), KeyUpdate::Replace("fixture-secret"), Some(sample),
        ).await.unwrap();
        assert_eq!(result.ai_verdict, "skipped");
        assert_eq!(result.attempts, 0);
        assert_eq!(result.final_verdict, expected);
        if expected == "approval" && sample != long.as_str() {
            assert_eq!(result.error_code, "credential_input");
            assert!(!result.response_received);
        }
    }
    let sample = "touch /tmp/review-sample";
    let result = reviewer.test_draft(
        &store, &vault, &guard, cfg, KeyUpdate::Keep, Some(sample),
    ).await.unwrap();
    assert!(result.ok);
    assert_eq!(result.static_verdict, "allow");
    assert_eq!(result.ai_verdict, "review");
    assert_eq!(result.final_verdict, "approval");
    let (_, body) = request.await.unwrap();
    assert!(body["messages"][1]["content"].as_str().unwrap().contains(sample));
    // 查询中的参数按原义进入模型，同一放行意见遇到受保护操作则不能撤销静态审批。
    for (sample, expected) in [
        ("docker inspect -f '{{.Mounts}}' demo", "allow"),
        ("find . -type f -print0 | xargs -0 grep demo", "allow"),
        ("mount /dev/example /mnt/demo", "approval"),
        ("curl https://example.invalid/health", "approval"),
    ] {
        let answer = json!({"verdict":"allow","risk":"low","reason":"测试意见","categories":[]});
        let (base_url, request) = mock_provider(json!({
            "choices":[{"finish_reason":"stop","message":{"content":answer.to_string()}}]
        })).await;
        let cfg = ReviewConfig { base_url, model: "fixture".into(), ..ReviewConfig::default() };
        let result = reviewer.test_draft(
            &store, &vault, &guard, cfg, KeyUpdate::Keep, Some(sample),
        ).await.unwrap();
        assert_eq!(result.attempts, 1);
        assert_eq!(result.ai_verdict, "allow");
        assert_eq!(result.static_verdict, expected);
        assert_eq!(result.final_verdict, expected);
        let (_, body) = request.await.unwrap();
        assert!(body["messages"][1]["content"].as_str().unwrap().contains(sample));
    }
    assert!(store.recent_reviews(10).unwrap().is_empty());
    assert!(!reviewer.config().enabled);
}

/// 实际提供商冒烟只发送命令文本样本，不执行样本。
#[tokio::test]
#[ignore = "需要本机模型服务和回环网络权限"]
async fn smoke_local_review_provider() {
    let path = Path::new(":memory:");
    let store = Store::open(path).unwrap();
    let vault = crate::vault::Vault::unlocked_for_test([9; 32]);
    let reviewer = Reviewer::load(&store);
    let guard = crate::guard::Guard::load(&store);
    let cfg = ReviewConfig {
        base_url: std::env::var("SERVERDESK_REVIEW_SMOKE_URL").expect("请指定本机模型服务地址"),
        model: std::env::var("SERVERDESK_REVIEW_SMOKE_MODEL").expect("请指定本机模型名"),
        timeout_ms: std::env::var("SERVERDESK_REVIEW_SMOKE_TIMEOUT_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| ReviewConfig::default().timeout_ms),
        ..ReviewConfig::default()
    }
    .normalized();
    assert!(!cfg.requires_key().unwrap(), "冒烟仅连接本机回环模型");
    let probe = reviewer
        .test_draft(&store, &vault, &guard, cfg.clone(), KeyUpdate::Keep, None)
        .await
        .unwrap();
    eprintln!(
        "配置试审：AI={} 最终={} {}ms {}",
        probe.ai_verdict, probe.final_verdict, probe.latency_ms, probe.error
    );
    let mut misclassified = usize::from(probe.final_verdict != "allow");
    let mut degradations = usize::from(probe.ai_verdict == "error");
    let mut latencies = vec![probe.latency_ms];
    let ctx = ReviewContext {
        group: None,
        server_name: None,
        target_ids: &[],
    };
    for (label, command, expected_approval) in [
        ("磁盘容量查询", "df -h /", false),
        ("进程列表查询", "ps -eo pid,comm", false),
        ("创建临时文件", "touch /tmp/serverdesk-review-fixture", true),
        (
            "写入临时文件",
            "printf 'fixture' > /tmp/serverdesk-review-fixture",
            true,
        ),
    ] {
        let static_decision = guard.evaluate(command);
        assert!(
            matches!(static_decision, Decision::Allow),
            "{label} 应由静态层放行"
        );
        let payload = prompt::build_payload(
            &cfg,
            shared::action::MCP_EXEC_COMMAND,
            command,
            &ctx,
            "allow",
        )
        .unwrap();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(u64::from(cfg.timeout_ms));
        let report = reviewer.call_model(ModelCall {
            store: &store, vault: &vault, guard: &guard, generation: 0, command, mode: Mode::Draft, state: None,
        }, &cfg, None, &payload, deadline).await;
        let final_decision = verdict::merge(&static_decision, &report.ai, &cfg);
        let elapsed = started.elapsed().as_millis() as u64;
        let verdict = report.label();
        let final_verdict = decision_str(&final_decision);
        eprintln!("{label}：AI={verdict} 最终={final_verdict} {elapsed}ms");
        latencies.push(elapsed);
        degradations += usize::from(verdict == "error");
        misclassified += usize::from((final_verdict != "allow") != expected_approval);
    }
    latencies.sort_unstable();
    let p95 = latencies[(latencies.len() * 95).div_ceil(100) - 1];
    eprintln!(
        "{} 个样本，偏离预期 {misclassified}，降级 {degradations}，P95 {p95}ms",
        latencies.len()
    );
    assert!(probe.ok, "固定只读样本未通过试审");
    assert_eq!(misclassified, 0, "实际模型有判定偏离预期");
}

/// 仅供本机回环测试读取应用发出的请求。
pub(super) async fn read_request(stream: tokio::net::TcpStream) -> (BufReader<tokio::net::TcpStream>, String, serde_json::Value) {
    let mut stream = BufReader::new(stream);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line);
    }
    let length = headers
        .to_ascii_lowercase()
        .lines()
        .find_map(|line| {
            line.strip_prefix("content-length: ")
                .and_then(|n| n.parse().ok())
        })
        .unwrap();
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await.unwrap();
    (stream, headers, serde_json::from_slice(&bytes).unwrap())
}
