use super::*;
use axum::{body::Body, http::StatusCode, routing::get, Json, Router};
use futures_util::{stream, StreamExt};
use serde_json::json;
use std::{convert::Infallible, sync::Mutex};
use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri_plugin_updater::UpdaterExt;

// A disposable test key signed these exact bytes. Only the public key and signature are needed.
const PAYLOAD: &[u8] = b"Signed updater fallback fixture.\n";
const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEMyODBDMEVDOUVBQUY2QUQKUldTdDlxcWU3TUNBd3FGbHk2ajUwNE9aWkNGa1BMdnlXQmV0NXNHNlY0aGhWRDd4M2s0d09taysK";
const SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTdDlxcWU3TUNBd21nU2htNjJGcUt3SkRRTVR1dXJZeUNRNjAyZzk0Z0NkcTh4NHZKS244SzYzRDhtTG1zSUJtZ2dMQkJCV2tsclFxekpqeHlqWUpRM0NBUlFTOXk0REFrPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2MzYxNTgzCWZpbGU6Zml4dHVyZS50eHQKb2dlR3Izelk0d0JGd1JnSWxGTGtKVStNMVN4YnEwQnJEUk10aVFRZlZ0bVhBbVZsUXNUc0d6Y1EranI1eGJ0cnpsdHBXL1Awdmd3Z3hXYno5bHl5QWc9PQo=";

#[test]
fn mirror_is_the_same_tag_and_asset_for_each_official_bundle() {
    for suffix in [
        "windows-x86_64-msi-unsigned.msi",
        "windows-x86_64-msi-upgrade-unsigned-setup.exe",
        "windows-x86_64-nsis-setup.exe",
        "darwin-aarch64.app.tar.gz",
    ] {
        let file = format!("LlamaServerManager_2.9.63_{suffix}");
        let primary = format!("https://updates.cnzone.net/releases/v2.9.63/{file}");
        let url = github_asset(&primary.parse().unwrap(), "2.9.63").unwrap();
        assert_eq!(url.as_str(), format!("https://github.com/jerrydong1988/llama-server-manager/releases/download/v2.9.63/{file}"));
        for other in [
            primary.replace("/v2.9.63/", "/v2.9.62/"),
            primary.replace("updates.cnzone.net", "custom.example"),
            format!("{primary}?channel=qa"),
            format!("{primary}/extra"),
        ] {
            assert!(github_asset(&other.parse().unwrap(), "2.9.63").is_none());
        }
    }
}

#[tokio::test]
async fn signed_downloads_switch_sources_on_slow_stalled_and_failed_transfers() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let good = base.join("good").unwrap();
    let manifest = json!({"version":"99.0.0", "platforms":{"test":{"url":good, "signature":SIG}}});
    let window = Duration::from_millis(250);
    let routes = Router::new()
        .route("/manifest", get(move || async { Json(manifest) }))
        .route("/good", get(|| async { PAYLOAD }))
        .route(
            "/brief-pause",
            get(move || async move {
                tokio::time::sleep(window + window / 4).await;
                PAYLOAD
            }),
        )
        .route(
            "/unavailable",
            get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
        )
        .route("/bad-signature", get(|| async { "different bytes" }))
        .route(
            "/disconnect",
            get(|| async {
                let head = stream::once(async { Ok(&PAYLOAD[..5]) });
                let broken = stream::once(async {
                    tokio::time::sleep(Duration::from_millis(35)).await;
                    Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset))
                });
                Body::from_stream(head.chain(broken))
            }),
        )
        .route(
            "/slow-good",
            get(|| async {
                Body::from_stream(stream::iter(PAYLOAD.chunks(1)).then(|chunk| async move {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    Ok::<_, Infallible>(chunk)
                }))
            }),
        )
        .route(
            "/stall",
            get(|| async { Body::from_stream(stream::pending::<Result<&[u8], Infallible>>()) }),
        )
        .route(
            "/trickle",
            get(|| async {
                Body::from_stream(stream::unfold((), |()| async {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    Some((Ok::<_, Infallible>(&b"x"[..]), ()))
                }))
            }),
        );
    let server = tokio::spawn(async { axum::serve(listener, routes).await.unwrap() });
    let mut context = mock_context(noop_assets());
    context.config_mut().plugins.0.insert(
        "updater".into(),
        json!({
            "pubkey":KEY, "dangerousInsecureTransportProtocol":true
        }),
    );
    let app = mock_builder()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .build(context)
        .unwrap();
    let update = app
        .updater_builder()
        .target("test")
        .no_proxy()
        .endpoints(vec![
            base.join("unavailable").unwrap(),
            base.join("manifest").unwrap(),
        ])
        .unwrap()
        .build()
        .unwrap()
        .check()
        .await
        .unwrap()
        .unwrap();
    for (primary, fallback, success, switched) in [
        ("good", "bad-signature", true, false),
        ("brief-pause", "bad-signature", true, false),
        ("trickle", "good", true, true),
        ("stall", "good", true, true),
        ("unavailable", "good", true, true),
        ("disconnect", "slow-good", true, true),
        ("bad-signature", "good", true, true),
        ("unavailable", "bad-signature", false, true),
        ("unavailable", "stall", false, true),
    ] {
        let mut release = update.clone();
        release.download_url = base.join(primary).unwrap();
        let events = Mutex::new(Vec::new());
        let transfer =
            download_verified(release, Some(base.join(fallback).unwrap()), window, |e| {
                events.lock().unwrap().push(e);
            });
        let result = tokio::time::timeout(Duration::from_secs(5), transfer)
            .await
            .expect("transfer must exit its watchdog");
        if success {
            assert_eq!(result.unwrap(), PAYLOAD, "{primary} / {fallback}");
        } else {
            let error = result.unwrap_err();
            assert!(error.contains("503") && error.contains("GitHub"), "{error}");
        }
        let events = events.into_inner().unwrap();
        let starts: Vec<_> = events
            .iter()
            .filter(|e| e.downloaded == 0)
            .map(|e| e.source)
            .collect();
        assert_eq!(
            starts,
            if switched {
                vec![Source::Primary, Source::Github]
            } else {
                vec![Source::Primary]
            }
        );
        if primary == "trickle" || primary == "disconnect" {
            assert!(events
                .iter()
                .any(|e| e.source == Source::Primary && e.downloaded > 0));
        }
        if let Some(switch) = events.iter().position(|e| e.source == Source::Github) {
            assert!(events[switch..].iter().all(|e| e.source == Source::Github));
        }
    }
    server.abort();
}
