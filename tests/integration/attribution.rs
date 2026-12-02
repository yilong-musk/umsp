//! Source IP is ledger attribution only: one key serves any device.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use crate::common::*;

/// The in-process router has no socket peer, so the auth layer treats it as
/// loopback and trusts the proxy-supplied header — the public path's shape.
fn chat_request_from_ip(mode: &str, xff: &str) -> Request<Body> {
    let mut req = chat_request(mode);
    req.headers_mut()
        .insert("x-forwarded-for", xff.parse().unwrap());
    req
}

#[tokio::test]
async fn one_key_serves_every_source_ip_and_each_row_records_it() {
    let dir = temp_dir("attribution");
    let (app, _, _) = gateway(&dir, 50 * 1024 * 1024).await;

    let response = app.clone().oneshot(chat_request("normal")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = app
        .clone()
        .oneshot(chat_request_from_ip("normal", "9.9.9.9"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let rows = wait_records(&dir, 2).await;
    let ips: Vec<String> = rows
        .iter()
        .filter_map(|row| row.client_ip.clone())
        .collect();
    assert!(ips.contains(&"127.0.0.1".to_string()), "{ips:?}");
    assert!(ips.contains(&"9.9.9.9".to_string()), "{ips:?}");
}

#[tokio::test]
async fn spoofed_left_entries_do_not_become_the_attributed_ip() {
    let dir = temp_dir("attribution-xff");
    let (app, _, _) = gateway(&dir, 50 * 1024 * 1024).await;

    let response = app
        .oneshot(chat_request_from_ip("normal", "1.2.3.4, 5.6.7.8, 9.9.9.9"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let rows = wait_records(&dir, 1).await;
    assert_eq!(rows[0].client_ip.as_deref(), Some("9.9.9.9"));
}
