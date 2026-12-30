//! 使用临时内存库和固定回环响应验证正式调用路径，不读取用户配置或访问真实供应商。
use super::*;
use crate::{
    guard::{AiRate, Guard},
    vault::Vault,
};
use serde_json::{json, Value};
use std::path::Path;
use tokio::{io::AsyncWriteExt, net::TcpListener};

struct Fixture {
    store: Store,
    vault: Vault,
    guard: Guard,
    rate: AiRate,
    reviewer: Reviewer,
    cfg: ReviewConfig,
}

impl Fixture {
    fn new() -> Self {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let guard = Guard::load(&store);
        guard.set_ai_enabled(&store, true).unwrap();
        let cfg = ReviewConfig {
            enabled: true,
            base_url: "http://127.0.0.1:1/v1".into(),
            model: "fixture".into(),
            timeout_ms: 2000,
            max_tokens: 120,
            ..ReviewConfig::default()
        };
        Self {
            reviewer: Reviewer::load(&store),
            store,
            vault: Vault::unlocked_for_test([9; 32]),
            guard,
            rate: AiRate::new(),
            cfg,
        }
    }

    fn call(&self) -> ModelCall<'_> {
        ModelCall {
            store: &self.store,
            vault: &self.vault,
            guard: &self.guard,
            generation: 0,
            command: "uptime",
            mode: Mode::Live(&self.rate, &[]),
            state: None,
        }
    }

    async fn run(&self) -> Report {
        self.reviewer
            .run_live(self.call(), &self.cfg, None, "uptime", [3; 32])
            .await
    }

    /// 每个响应必须且只可消费一次。若调用方意外重试，连接将失败并导致断言失败。
    async fn serve(&mut self, responses: Vec<(u16, Value)>) -> tokio::task::JoinHandle<Vec<Value>> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        self.cfg.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, response) in responses {
                let (socket, _) = tokio::time::timeout(Duration::from_secs(4), listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
                let (mut stream, _, request) = probe_tests::read_request(socket).await;
                requests.push(request);
                let body = response.to_string();
                let reply = format!("HTTP/1.1 {status} test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
            requests
        })
    }
}

fn answer() -> Value {
    json!({"verdict":"allow","reason":"只读","risk":"low","categories":[]})
}

fn openai(finish: &str, content: &str) -> (u16, Value) {
    (
        200,
        json!({"choices":[{"finish_reason":finish,"message":{"content":content}}]}),
    )
}

#[tokio::test]
async fn queued_cache_hit_precedes_breaker_and_rate_limit() {
    let f = Fixture::new();
    let permits = f
        .reviewer
        .sem
        .acquire_many(REVIEW_CONCURRENCY as u32)
        .await
        .unwrap();
    let waiter = f.run();
    tokio::pin!(waiter);
    tokio::select! {
        biased;
        _ = &mut waiter => panic!("并发额度尚未释放"),
        _ = tokio::task::yield_now() => {}
    }
    f.reviewer
        .cache_put([3; 32], verdict::AiReview::manual_confirmation("需复核"));
    for _ in 0..breaker::THRESHOLD {
        f.reviewer.breaker.admit().unwrap().finish(false);
    }
    for _ in 0..REVIEW_RATE_PER_MIN {
        f.rate.check(REVIEW_RATE_PER_MIN).unwrap();
    }
    drop(permits);
    let hit = waiter.await;
    assert!(hit.cached());
    assert_eq!(hit.usage.attempts, 0);
    let other = || f.reviewer.run_live(f.call(), &f.cfg, None, "df", [4; 32]);
    assert_eq!(other().await.status.code(), "breaker");
    f.reviewer.breaker.reset();
    assert_eq!(other().await.status.code(), "rate_limited");
}

#[tokio::test]
async fn same_key_cache_wakes_waiter_without_a_free_permit() {
    // 分别覆盖先等到同键通知、从一开始就等并发许可两种时序。
    for saturated in [false, true] {
        let f = Fixture::new();
        let (owner, _slot) = f.reviewer.permit_for([3; 32], true).await;
        let occupy_rest = || {
            f.reviewer
                .sem
                .try_acquire_many((REVIEW_CONCURRENCY - 1) as u32)
                .unwrap()
        };
        let busy = saturated.then(occupy_rest);
        let waiter = f.run();
        tokio::pin!(waiter);
        tokio::select! {
            biased;
            _ = &mut waiter => panic!("同键请求尚未完成"),
            _ = tokio::task::yield_now() => {}
        }
        let _busy = busy.unwrap_or_else(occupy_rest);
        f.reviewer
            .cache_put([4; 32], verdict::AiReview::manual_confirmation("其他请求"));
        tokio::select! {
            biased;
            _ = &mut waiter => panic!("无关缓存不能结束本次等待"),
            _ = tokio::task::yield_now() => {}
        }
        f.reviewer
            .cache_put([3; 32], verdict::AiReview::manual_confirmation("当前请求"));
        drop(owner);
        // 保持全部许可被占用，模拟许可转给了其他慢请求。
        let hit = tokio::time::timeout(Duration::from_millis(500), waiter)
            .await
            .expect("同键结果已就绪，不应再次等待并发额度");
        assert!(hit.cached());
        assert_eq!(hit.reason(), "当前请求");
        assert_eq!(hit.usage.attempts, 0);
        assert_eq!(f.reviewer.sem.available_permits(), 0);
    }
}

#[tokio::test]
async fn queued_cache_notification_rechecks_authorization() {
    let f = Fixture::new();
    let _busy = f.reviewer.sem.try_acquire_many(REVIEW_CONCURRENCY as u32).unwrap();
    let waiter = f.run();
    tokio::pin!(waiter);
    tokio::select! {
        biased;
        _ = &mut waiter => panic!("应当等待并发额度"),
        _ = tokio::task::yield_now() => {}
    }
    f.vault.lock();
    f.reviewer
        .cache_put([3; 32], verdict::AiReview::manual_confirmation("旧结果"));
    let result = tokio::time::timeout(Duration::from_millis(500), waiter)
        .await
        .expect("收到同键结果后应立即重新检查授权");
    assert_eq!(result.status.code(), "access_changed");
    assert!(!result.cached());
    assert_eq!(result.usage.attempts, 0);
}

#[tokio::test]
async fn queue_deadline_and_stale_generation_do_not_send_or_trip_breaker() {
    let mut f = Fixture::new();
    f.cfg.timeout_ms = 10;
    let permits = f
        .reviewer
        .sem
        .acquire_many(REVIEW_CONCURRENCY as u32)
        .await
        .unwrap();
    let queued = f.run().await;
    assert_eq!(queued.status.code(), "queue_timeout");
    assert_eq!(queued.usage.attempts, 0);
    drop(permits);
    f.reviewer
        .set_config(&f.store, &f.vault, f.cfg.clone(), KeyUpdate::Keep)
        .unwrap();
    let stale = f.run().await;
    assert_eq!(stale.status.code(), "access_changed");
    assert_eq!(stale.usage.attempts, 0);
    assert_eq!(f.reviewer.breaker.snapshot(), (0, 0));
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn truncated_thinking_retries_once_and_cache_does_not_rebill() {
    let mut f = Fixture::new();
    f.cfg.protocol = config::Protocol::Anthropic;
    let requests = f.serve(vec![
        (200,json!({"stop_reason":"max_tokens","content":[{"type":"thinking","thinking":"不应当作正文"}],"usage":{"input_tokens":70,"output_tokens":120}})),
        (200,json!({"stop_reason":"end_turn","content":[{"type":"text","text":answer().to_string()}],"usage":{"input_tokens":73,"output_tokens":48}})),
    ]).await;
    let (report, other) = tokio::join!(f.run(), f.run());
    let (report, cached) = if report.cached() {
        (other, report)
    } else {
        (report, other)
    };
    let requests = requests.await.unwrap();
    assert_eq!(requests[0]["max_tokens"], 120);
    assert_eq!(requests[1]["max_tokens"], 512);
    assert_eq!(requests[0]["messages"], requests[1]["messages"]);
    assert_eq!(report.label(), "allow");
    assert_eq!(report.usage.attempts, 2);
    assert!(report.usage.budget_retried);
    assert_eq!(
        (report.usage.tokens_in, report.usage.tokens_out),
        (143, 168)
    );
    assert!(cached.cached());
    assert_eq!(
        (
            cached.usage.tokens_in,
            cached.usage.tokens_out,
            cached.usage.attempts
        ),
        (0, 0, 0)
    );
    assert_eq!(f.cfg.max_tokens, 120);
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn format_fallback_and_budget_retry_are_bounded_and_keep_strict_decisions() {
    let mut f = Fixture::new();
    f.cfg.max_tokens = 3000;
    let requests = f
        .serve(vec![
            (400, json!({})),
            openai("length", "{"),
            openai("length", "{"),
            openai(
                "length",
                &json!({"verdict":"deny", "risk":"high","reason":"高风险","categories":[]})
                    .to_string(),
            ),
            openai("length", &answer().to_string()),
            openai("length", ""),
            openai("length", ""),
        ])
        .await;
    let report = f.run().await;
    assert_eq!(report.status.code(), "truncated");
    assert_eq!(report.usage.attempts, 3);
    assert!(report.usage.budget_retried);
    assert_eq!(report.usage.token_budget, 4096);
    f.cfg.deny_mode = config::DenyMode::Reject;
    let deny = f.run().await;
    assert_eq!(deny.usage.attempts, 1);
    assert_eq!(deny.label(), "deny");
    assert!(matches!(
        verdict::merge(&Decision::Allow, &deny.ai, &f.cfg),
        Decision::Blocked(_)
    ));
    f.cfg.failure_policy = config::FailurePolicy::Allow;
    let partial = f.run().await;
    assert_eq!(partial.usage.attempts, 1);
    assert!(matches!(
        verdict::merge(&Decision::Allow, &partial.ai, &f.cfg),
        Decision::NeedsApproval(_)
    ));
    f.cfg.retry_truncated = false;
    assert_eq!(f.run().await.usage.attempts, 1);
    f.cfg.retry_truncated = true;
    f.cfg.max_tokens = 4096;
    assert_eq!(f.run().await.usage.attempts, 1);
    let requests = requests.await.unwrap();
    assert!(requests[0].get("response_format").is_some());
    assert!(requests[1].get("response_format").is_none());
    assert!(requests[2].get("response_format").is_none());
    assert_eq!(f.reviewer.breaker.snapshot(), (0, 0));
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn only_service_failures_trip_breaker_and_no_bad_output_is_cached() {
    let mut f = Fixture::new();
    let replies = f
        .serve(vec![
            openai("stop", ""),
            openai("stop", ""),
            openai("stop", ""),
            openai("stop", "{}"),
            openai("stop", "无判定"),
            (401, json!({"error":"fixture-private"})),
            (429, json!({})),
            (503, json!({})),
            (408, json!({})),
        ])
        .await;
    for expected in [
        "empty_output",
        "empty_output",
        "empty_output",
        "format",
        "parse",
        "auth_failed",
        "provider_rate_limited",
        "provider_unavailable",
        "provider_timeout",
        "breaker",
    ] {
        let report = f.run().await;
        assert_eq!(report.status.code(), expected);
        assert_eq!(report.usage.attempts, u32::from(expected != "breaker"));
        assert!(!report.reason().contains("fixture-private"));
        assert!(!report.cached());
    }
    assert_eq!(replies.await.unwrap().len(), 9);
    let info = f.reviewer.info(&f.store, &f.vault);
    assert_eq!(info.service_failures, 3);
    assert!(info.breaker_remaining_secs > 0 && info.breaker_remaining_secs <= 60);
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn retry_is_charged_to_same_rate_limit() {
    let mut f = Fixture::new();
    let replies = f.serve(vec![openai("length", "")]).await;
    for _ in 1..REVIEW_RATE_PER_MIN {
        f.rate.check(REVIEW_RATE_PER_MIN).unwrap();
    }
    let report = f.run().await;
    assert_eq!(report.status.code(), "rate_limited");
    assert_eq!(report.usage.attempts, 1);
    assert!(!report.usage.budget_retried);
    assert_eq!(replies.await.unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn format_fallback_does_not_clear_consecutive_service_failures() {
    let mut f = Fixture::new();
    let mut responses = Vec::new();
    for _ in 0..breaker::THRESHOLD {
        responses.extend([(400, json!({})), (503, json!({}))]);
    }
    let requests = f.serve(responses).await;
    for _ in 0..breaker::THRESHOLD {
        assert_eq!(f.run().await.status.code(), "provider_unavailable");
    }
    assert_eq!(f.run().await.status.code(), "breaker");
    assert_eq!(requests.await.unwrap().len(), 6);
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn locking_during_a_response_stops_retry_and_cache_population() {
    for draft in [false, true] {
        let mut f = Fixture::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        f.cfg.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let provider = async {
            let (socket, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let (mut stream, _, _) = probe_tests::read_request(socket).await;
            f.vault.lock();
            let body = if draft {
                openai("length", "").1
            } else {
                openai("stop", &answer().to_string()).1
            }
            .to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
        };
        let attempt = async {
            if draft {
                let result = f
                    .reviewer
                    .test_draft(
                        &f.store,
                        &f.vault,
                        &f.guard,
                        f.cfg.clone(),
                        KeyUpdate::Keep,
                        None,
                    )
                    .await
                    .unwrap();
                assert_eq!(result.error_code, "access_changed");
                assert_eq!(result.attempts, 1);
                assert!(!result.budget_retried);
            } else {
                let report = f.run().await;
                assert_eq!(report.status.code(), "access_changed");
                assert_eq!(report.usage.attempts, 1);
                assert!(f
                    .reviewer
                    .cache_get(&[3; 32], Duration::from_secs(60))
                    .is_none());
            }
        };
        tokio::join!(attempt, provider);
    }
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn completed_approval_preserves_received_result_but_forbids_retry() {
    for (status, reply) in [openai("stop", &answer().to_string()), openai("length", "")] {
        let mut f = Fixture::new();
        f.cfg.failure_policy = config::FailurePolicy::Allow;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        f.cfg.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (call, close) = crate::ipc::test_call();
        let provider = async {
            let (socket, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let (mut stream, _, _) = probe_tests::read_request(socket).await;
            close();
            let body = reply.to_string();
            let response = format!(
                "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        };
        let (result, _) = tokio::join!(crate::ipc::with_call(Some(call), f.run()), provider);
        assert_eq!(result.usage.attempts, 1);
        if reply["choices"][0]["finish_reason"] == "stop" {
            assert_eq!(result.label(), "allow");
        } else {
            assert_eq!(result.status.code(), "call_ended");
            assert!(matches!(
                result.decision(&Decision::Allow, &f.cfg),
                Decision::Blocked(_)
            ));
        }
        assert!(f
            .reviewer
            .cache_get(&[3; 32], Duration::from_secs(60))
            .is_none());
    }
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn verified_gateway_compatibility_saves_a_request_but_never_reuses_a_verdict() {
    let mut f = Fixture::new();
    f.cfg.cache_ttl_secs = 0;
    let ok = || openai("stop", &answer().to_string());
    let replies = f.serve(vec![
        (400, json!({})), ok(), // 首次发现网关需要兼容格式
        ok(), // 试审仍从默认格式开始
        openai("stop", r#"{"verdict":"deny","reason":"拒绝","risk":"high","categories":[]}"#),
        openai("stop", "{}"), // 异常判定作废兼容记录，不自动重发
        (400, json!({})), ok(),
        ok(), // 过期后重新尝试默认格式
        (400, json!({})), ok(),
    ]).await;
    assert_eq!(f.run().await.usage.attempts, 2);
    let draft = f.reviewer.test_draft(
        &f.store, &f.vault, &f.guard, f.cfg.clone(), KeyUpdate::Keep, None,
    ).await.unwrap();
    assert!(draft.ok);
    let deny = f.run().await;
    assert_eq!(deny.usage.attempts, 1);
    assert_eq!(deny.label(), "deny");
    assert!(!deny.cached());
    assert_eq!(f.run().await.status.code(), "format");
    assert_eq!(f.run().await.usage.attempts, 2);
    f.reviewer.cfg.write().unwrap().plain_json_until = Some(Instant::now());
    assert_eq!(f.run().await.usage.attempts, 1);
    assert_eq!(f.run().await.usage.attempts, 2);
    assert!(f.reviewer.cfg.read().unwrap().plain_json_until.is_some());
    f.reviewer.set_config(&f.store, &f.vault, f.cfg.clone(), KeyUpdate::Keep).unwrap();
    assert!(f.reviewer.cfg.read().unwrap().plain_json_until.is_none());
    let formats: Vec<_> = replies.await.unwrap().iter()
        .map(|body| body.get("response_format").is_some()).collect();
    assert_eq!(formats, [true, false, true, false, false, true, false, true, true, false]);
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn gateway_timeout_is_distinct_from_an_incomplete_body_and_is_not_retried() {
    let mut f = Fixture::new();
    let replies = f.serve(vec![
        (408, json!({"message":"fixture-private"})),
        (504, json!({"message":"fixture-private"})),
    ]).await;
    for code in [408, 504] {
        let result = f.run().await;
        assert_eq!(result.status.code(), "provider_timeout");
        assert_eq!(result.usage.attempts, 1);
        assert!(result.usage.received);
        assert!(result.reason().contains(&format!("HTTP {code}")));
        assert!(!result.reason().contains("fixture-private"));
        assert!(matches!(result.decision(&Decision::Allow, &f.cfg), Decision::NeedsApproval(_)));
    }
    assert_eq!(replies.await.unwrap().len(), 2);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    f.cfg.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    f.cfg.timeout_ms = 1000;
    let provider = async {
        let (socket, _) = listener.accept().await.unwrap();
        let (mut stream, _, _) = probe_tests::read_request(socket).await;
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{").await.unwrap();
        std::future::pending::<()>().await;
    };
    let report = tokio::select! {
        result = f.run() => result,
        _ = provider => unreachable!(),
    };
    assert_eq!(report.status.code(), "read_timeout");
    assert!(report.usage.received);
    assert_eq!(report.usage.attempts, 1);
    assert_eq!(f.reviewer.breaker.snapshot().0, 3);
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn budget_retry_shares_deadline_and_reports_timeout() {
    let mut f = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    f.cfg.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    f.cfg.timeout_ms = 1000;
    let provider = async {
        let (socket, _) = listener.accept().await.unwrap();
        let (mut stream, _, _) = probe_tests::read_request(socket).await;
        let body = openai("length", "").1.to_string();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).await.unwrap();
        let (_held, _) = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
    };
    let result = tokio::time::timeout(Duration::from_millis(1450), async {
        tokio::select! {
            result = f.run() => result,
            _=provider=>unreachable!(),
        }
    })
    .await
    .expect("扩容不能重置审查超时");
    assert_eq!(result.status.code(), "response_timeout");
    assert!(result.reason().contains("第 2 次请求"));
    assert!(result.reason().contains("1000 ms"));
    assert_eq!(result.usage.attempts, 2);
    assert!(result.usage.budget_retried);
    assert_eq!(f.reviewer.breaker.snapshot().0, 1);
}

#[tokio::test]
async fn revoked_target_or_new_static_block_prevents_sending() {
    let f = Fixture::new();
    let targets = vec!["deleted-target".to_string()];
    let mut call = f.call();
    call.mode = Mode::Live(&f.rate, &targets);
    let result = f
        .reviewer
        .run_live(call, &f.cfg, None, "uptime", [6; 32])
        .await;
    assert_eq!(result.status.code(), "access_changed");
    assert_eq!(result.usage.attempts, 0);
    let mut rules = crate::guard::GuardRules::default();
    rules.deny.push("uptime".to_string());
    f.guard
        .set_rules(&f.store, rules, crate::guard::GuardRuleScope::Rules)
        .unwrap();
    let denied = f.run().await;
    assert_eq!(denied.status.code(), "access_changed");
    assert_eq!(denied.usage.attempts, 0);
}

#[tokio::test]
async fn queue_timeout_rechecks_revoked_access_before_failure_policy() {
    let mut f = Fixture::new();
    f.cfg.failure_policy = config::FailurePolicy::Allow;
    f.cfg.timeout_ms = 40;
    let _permits = f
        .reviewer
        .sem
        .acquire_many(REVIEW_CONCURRENCY as u32)
        .await
        .unwrap();
    let queued = f.run();
    tokio::pin!(queued);
    tokio::select! {
        biased;
        _ = &mut queued => panic!("应当等待并发额度"),
        _ = tokio::task::yield_now() => {}
    }
    let mut rules = crate::guard::GuardRules::default();
    rules.deny.push("uptime".to_string());
    f.guard
        .set_rules(&f.store, rules, crate::guard::GuardRuleScope::Rules)
        .unwrap();
    let result = queued.await;
    assert_eq!(result.status.code(), "access_changed");
    assert_eq!(result.usage.attempts, 0);
    assert!(matches!(
        result.decision(&Decision::Allow, &f.cfg),
        Decision::Blocked(_)
    ));
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn concurrent_breaker_cancels_fallback_and_budget_retries() {
    for (status, reply) in [(400, json!({})), openai("length", "")] {
        let mut f = Fixture::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        f.cfg.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let provider = async {
            let (socket, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let (mut stream, _, _) = probe_tests::read_request(socket).await;
            for _ in 0..breaker::THRESHOLD {
                f.reviewer.breaker.admit().unwrap().finish(false);
            }
            let body = reply.to_string();
            let reply = format!(
                "HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            drop(listener);
        };
        let (report, _) = tokio::join!(f.run(), provider);
        assert_eq!(report.usage.attempts, 1);
        assert_eq!(report.status.code(), "breaker");
        assert!(f.reviewer.breaker.is_open());
        for _ in 1..REVIEW_RATE_PER_MIN {
            f.rate.check(REVIEW_RATE_PER_MIN).unwrap();
        }
    }
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn only_fixed_validation_uses_the_readonly_template_policy() {
    let mut f = Fixture::new();
    let mut rules = crate::guard::GuardRules {
        whitelist_mode: true,
        whitelist: vec!["df -h".into()],
        ..Default::default()
    };
    f.guard
        .set_rules(&f.store, rules.clone(), crate::guard::GuardRuleScope::Rules)
        .unwrap();
    let requests = f.serve(vec![openai("stop", &answer().to_string())]).await;
    let test = |sample| {
        f.reviewer.test_draft(
            &f.store,
            &f.vault,
            &f.guard,
            f.cfg.clone(),
            KeyUpdate::Keep,
            sample,
        )
    };
    let custom = test(Some("uptime")).await.unwrap();
    assert_eq!(custom.error_code, "blocked_by_static");
    assert_eq!(custom.attempts, 0);
    let fixed = test(None).await.unwrap();
    assert!(fixed.ok, "{}", fixed.error_code);
    assert_eq!(requests.await.unwrap().len(), 1);
    rules.deny.push("uptime".into());
    f.guard
        .set_rules(&f.store, rules, crate::guard::GuardRuleScope::Rules)
        .unwrap();
    let denied = test(None).await.unwrap();
    assert_eq!(denied.error_code, "blocked_by_static");
    assert_eq!(denied.attempts, 0);
}

#[tokio::test]
#[ignore = "需要本机回环网络权限"]
async fn empty_output_keeps_reported_usage_without_copying_reasoning() {
    let mut f = Fixture::new();
    f.cfg.protocol = config::Protocol::Anthropic;
    let requests = f
        .serve(vec![(
            200,
            json!({"stop_reason":"end_turn",
        "content":[{"type":"thinking","thinking":"私有推理样本"}],
        "usage":{"input_tokens":101,"output_tokens":120}}),
        )])
        .await;
    let report = f.run().await;
    assert_eq!(report.status.code(), "empty_output");
    assert_eq!(
        (report.usage.tokens_in, report.usage.tokens_out),
        (101, 120)
    );
    assert!(!report.reason().contains("私有推理样本"));
    assert_eq!(requests.await.unwrap().len(), 1);
}
