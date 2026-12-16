use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::routing::post;

use super::*;

#[test]
fn debug_output_redacts_tokens() {
    let session = Session {
        access_token: "secret-access".into(),
        refresh_token: "secret-refresh".into(),
        expires_at: "2026-11-20T00:00:00Z".into(),
        token_type: "Bearer".into(),
        scope: "cli".into(),
        client_id: String::new(),
        token_url: String::new(),
        resource: String::new(),
        subject: Some("private-subject".into()),
    };
    let text = format!("{session:?}");
    assert!(!text.contains("private-subject"));
    assert!(!text.contains("secret-access"), "{text}");
    assert!(!text.contains("secret-refresh"), "{text}");
    assert!(text.contains("redacted"), "{text}");
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("umsp-sessions-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn plan_store(tag: &str) -> SessionStore {
    SessionStore::new(
        temp_dir(tag),
        crate::upstream::build_login_client().unwrap(),
    )
}

fn plan_response() -> serde_json::Value {
    serde_json::json!({"access_token":"test-access", "refresh_token":"test-refresh"})
}

#[tokio::test]
async fn chatgpt_never_replaces_an_existing_registration() {
    let store = plan_store("chatgpt-registration");
    let token = plan_response();
    store
        .save_chatgpt("chatgpt", &token, "client", "account", None)
        .await
        .unwrap();
    let saved = store
        .chatgpt_registration("chatgpt", false)
        .unwrap()
        .unwrap();
    let path = session_path(store.dir(), "chatgpt").unwrap();
    let before = std::fs::read(&path).unwrap();
    for (client, subject, expected) in [
        ("other", "account", Some(&saved)),
        ("client", "wrong", Some(&saved)),
        ("client", "account", None),
    ] {
        assert!(
            store
                .save_chatgpt("chatgpt", &token, client, subject, expected)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    store
        .save_chatgpt("chatgpt", &token, "client", "account", Some(&saved))
        .await
        .unwrap();
    let session = store.read(&path).unwrap();
    let fresh = oauth::session_from_token(&token, Some(&session)).unwrap();
    assert_eq!(fresh.subject.as_deref(), Some("account"));
    assert_eq!(fresh.client_id, "client");
    remove_session(store.dir(), "chatgpt").unwrap();
    assert!(
        store
            .save_chatgpt("chatgpt", &token, "client", "account", Some(&saved))
            .await
            .is_err()
    );
    assert!(!path.exists());
    std::fs::remove_dir_all(store.dir()).unwrap();
}

#[tokio::test]
async fn logout_does_not_race_session_write() {
    let store = plan_store("chatgpt-logout");
    store
        .save_chatgpt("chatgpt", &plan_response(), "client", "account", None)
        .await
        .unwrap();
    let path = session_path(store.dir(), "chatgpt").unwrap();
    let guard = acquire_file_lock("chatgpt", &path).await.unwrap();
    assert!(remove_session(store.dir(), "chatgpt").is_err());
    assert!(path.exists());
    drop(guard);
    assert!(remove_session(store.dir(), "chatgpt").unwrap());
    std::fs::remove_dir_all(store.dir()).unwrap();
}

#[tokio::test]
async fn legacy_chatgpt_binding_is_explicit_and_one_time() {
    let store = plan_store("legacy-chatgpt");
    let path = session_path(store.dir(), "chatgpt").unwrap();
    assert!(store.chatgpt_registration("chatgpt", true).is_err());
    let mut legacy = plan_response();
    legacy["expires_at"] = "2099-01-01T00:00:00Z".into();
    legacy["client_id"] = "client".into();
    legacy["token_url"] = crate::chatgpt_oauth::TOKEN_URL.into();
    legacy["resource"] = crate::chatgpt_oauth::RESOURCE.into();
    std::fs::write(&path, legacy.to_string()).unwrap();
    assert_eq!(store.access_token("chatgpt").await.unwrap(), "test-access");
    assert!(store.chatgpt_registration("chatgpt", false).is_err());
    let pending = store
        .chatgpt_registration("chatgpt", true)
        .unwrap()
        .unwrap();
    assert_eq!(pending.client_id, "client");
    store
        .save_chatgpt(
            "chatgpt",
            &plan_response(),
            "client",
            "account",
            Some(&pending),
        )
        .await
        .unwrap();
    assert!(store.chatgpt_registration("chatgpt", true).is_err());
    assert!(
        store
            .chatgpt_registration("chatgpt", false)
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .save_chatgpt(
                "chatgpt",
                &plan_response(),
                "client",
                "other",
                Some(&pending)
            )
            .await
            .is_err()
    );
    std::fs::write(&path, "invalid").unwrap();
    assert!(store.chatgpt_registration("chatgpt", false).is_err());
    std::fs::remove_dir_all(store.dir()).unwrap();
}

#[test]
fn session_files_are_per_provider_and_private() {
    let dir = temp_dir("split");
    write_session(
        &dir,
        "grok",
        "access-a",
        "refresh-a",
        "2099-01-01T00:00:00Z",
    )
    .unwrap();
    write_session(
        &dir,
        "grok-2",
        "access-b",
        "refresh-b",
        "2099-01-01T00:00:00Z",
    )
    .unwrap();
    let a = std::fs::read_to_string(session_path(&dir, "grok").unwrap()).unwrap();
    let b = std::fs::read_to_string(session_path(&dir, "grok-2").unwrap()).unwrap();
    assert!(a.contains("access-a"));
    assert!(a.contains("refresh-a"));
    assert!(!a.contains("access-b"));
    assert!(b.contains("refresh-b"));
    assert!(!b.contains("refresh-a"));
    let mode = crate::envfile::file_mode(&session_path(&dir, "grok").unwrap()).unwrap();
    assert_eq!(mode, 0o600, "session mode {mode:o}");
    assert!(remove_session(&dir, "grok").unwrap());
    assert!(!session_ready(&dir, "grok"));
    assert!(session_ready(&dir, "grok-2"));
    assert!(session_path(&dir, "../grok").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[derive(Clone)]
struct TokenFake {
    hits: Arc<AtomicU64>,
}

async fn token_fake(State(fake): State<TokenFake>, body: String) -> String {
    let n = fake.hits.fetch_add(1, Ordering::SeqCst);
    assert!(body.contains("client_id=test-client"), "{body}");
    if body.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code")
        || body.contains("grant_type=urn:ietf:params:oauth:grant-type:device_code")
    {
        return r#"{"access_token":"device-access","refresh_token":"device-refresh","expires_in":3600,"token_type":"Bearer"}"#.into();
    }
    assert!(body.contains("refresh_token="), "{body}");
    format!(
        r#"{{"access_token":"refreshed-{n}","refresh_token":"refresh-{n}","expires_in":3600,"token_type":"Bearer"}}"#
    )
}

async fn device_fake() -> &'static str {
    r#"{"device_code":"dev","user_code":"ABCD-1234","verification_uri":"https://auth.example/device","expires_in":600,"interval":1}"#
}

async fn start_oauth() -> (String, TokenFake) {
    let fake = TokenFake {
        hits: Arc::new(AtomicU64::new(0)),
    };
    let app = Router::new()
        .route("/oauth2/device/code", post(device_fake))
        .route("/oauth2/token", post(token_fake))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), fake)
}

fn http_client() -> reqwest::Client {
    let _ = rustls::crypto::ring::default_provider().install_default();
    crate::upstream::build_login_client().unwrap()
}

#[tokio::test]
async fn login_and_refresh_do_not_cross_providers() {
    let dir = temp_dir("oauth");
    let (base, fake) = start_oauth().await;
    let store = SessionStore::with_endpoints(
        dir.clone(),
        http_client(),
        &format!("{base}/oauth2/device/code"),
        &format!("{base}/oauth2/token"),
        "test-client",
    );
    store.login("grok", false).await.unwrap();
    write_session(
        &dir,
        "grok-2",
        "other-access",
        "other-refresh",
        "2099-01-01T00:00:00Z",
    )
    .unwrap();
    let before = std::fs::read_to_string(session_path(&dir, "grok-2").unwrap()).unwrap();

    let token = store.access_token("grok").await.unwrap();
    assert_eq!(token, "device-access");
    // Force a refresh by pretending the proxy rejected the current token.
    let refreshed = store
        .refresh_rejected("grok", "device-access")
        .await
        .unwrap();
    assert!(refreshed.starts_with("refreshed-"), "{refreshed}");
    let grok = std::fs::read_to_string(session_path(&dir, "grok").unwrap()).unwrap();
    assert!(grok.contains(&refreshed));
    assert!(!grok.contains("other-refresh"));
    let after = std::fs::read_to_string(session_path(&dir, "grok-2").unwrap()).unwrap();
    assert_eq!(before, after, "the other account's session must stay put");
    assert!(fake.hits.load(Ordering::SeqCst) >= 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_rotated_session_is_not_overwritten() {
    let dir = temp_dir("race");
    let (base, _) = start_oauth().await;
    let store = SessionStore::with_endpoints(
        dir.clone(),
        http_client(),
        &format!("{base}/oauth2/device/code"),
        &format!("{base}/oauth2/token"),
        "test-client",
    );
    write_session(
        &dir,
        "grok",
        "old-access",
        "old-refresh",
        "2000-01-01T00:00:00Z",
    )
    .unwrap();
    // Simulate a login that lands while refresh is in flight: the file no
    // longer holds the refresh token we started with, so the store keeps it.
    let path = session_path(&dir, "grok").unwrap();
    let stale = store.read(&path).unwrap();
    write_session(
        &dir,
        "grok",
        "login-access",
        "login-refresh",
        "2099-01-01T00:00:00Z",
    )
    .unwrap();
    let kept = store
        .refresh_and_store("grok", &path, &stale)
        .await
        .unwrap();
    assert_eq!(kept.access_token, "login-access");
    assert_eq!(kept.refresh_token, "login-refresh");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cross_process_flock_serializes_concurrent_refreshes_across_stores() {
    let dir = temp_dir("cross-proc-flock");
    let hits = Arc::new(AtomicU64::new(0));
    let hits_for_app = Arc::clone(&hits);
    let app = Router::new().route(
        "/oauth2/token",
        post(move |_body: String| {
            let hits = Arc::clone(&hits_for_app);
            async move {
                // Hold the first refresh open long enough for the second
                // store to reach the flock and wait behind it.
                tokio::time::sleep(Duration::from_millis(80)).await;
                let n = hits.fetch_add(1, Ordering::SeqCst);
                format!(
                    r#"{{"access_token":"fresh-{n}","refresh_token":"rot-{n}","expires_in":3600,"token_type":"Bearer"}}"#
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base = format!("http://{addr}");

    write_session(
        &dir,
        "grok",
        "expired-access",
        "old-refresh",
        "2000-01-01T00:00:00Z",
    )
    .unwrap();

    // Two independent SessionStore instances do not share an in-process
    // tokio::Mutex (simulating daemon + CLI racing on the same file).
    let store_a = SessionStore::with_endpoints(
        dir.clone(),
        http_client(),
        &format!("{base}/oauth2/device/code"),
        &format!("{base}/oauth2/token"),
        "test-client",
    );
    let store_b = SessionStore::with_endpoints(
        dir.clone(),
        http_client(),
        &format!("{base}/oauth2/device/code"),
        &format!("{base}/oauth2/token"),
        "test-client",
    );

    let (tok_a, tok_b) = tokio::join!(store_a.access_token("grok"), store_b.access_token("grok"),);
    let tok_a = tok_a.unwrap();
    let tok_b = tok_b.unwrap();
    assert_eq!(tok_a, "fresh-0");
    assert_eq!(tok_b, "fresh-0");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "second store must reuse the rotated session after acquiring flock"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cached_session_reuses_token_and_reloads_on_external_update() {
    let dir = temp_dir("cache-reload");
    let store = SessionStore::new(dir.clone(), http_client());
    write_session(
        &dir,
        "grok",
        "token-v1",
        "refresh-v1",
        "2099-01-01T00:00:00Z",
    )
    .unwrap();
    assert_eq!(store.access_token("grok").await.unwrap(), "token-v1");
    assert_eq!(store.access_token("grok").await.unwrap(), "token-v1");

    // External atomic update (e.g. `umsp login`) replaces the file inode.
    write_session(
        &dir,
        "grok",
        "token-v2",
        "refresh-v2",
        "2099-01-01T00:00:00Z",
    )
    .unwrap();
    assert_eq!(store.access_token("grok").await.unwrap(), "token-v2");
    let _ = std::fs::remove_dir_all(&dir);
}
