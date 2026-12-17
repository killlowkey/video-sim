use super::*;
use axum::{
    body::{Body, to_bytes},
    http::Method,
};
use serde_json::{Value, json};
use tower::ServiceExt;

fn request(method: Method, uri: &str, value: Option<Value>) -> Request {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:8080")
        .header(header::CONTENT_TYPE, "application/json")
        .body(value.map_or_else(Body::empty, |v| Body::from(v.to_string())))
        .unwrap()
}

async fn body(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn embedded_console_and_rest_lifecycle() -> anyhow::Result<()> {
    let gb_settings = Arc::new(RwLock::new(GbSettings::default()));
    let media = Arc::new(MediaLibrary::in_memory());
    let mut registry = DriverRegistry::default();
    registry.register(Arc::new(TemplateDriver))?;
    for driver in sim_proto::drivers_with_context(Arc::clone(&gb_settings), Arc::clone(&media)) {
        registry.register(driver)?;
    }
    let engine = Arc::new(Engine::new(registry, Repository::in_memory().await?));
    let app = app(
        api::ApiState {
            engine,
            gb_settings,
            media,
        },
        None,
        CancellationToken::new(),
        "127.0.0.1".into(),
        8080,
    );

    let response = app
        .clone()
        .oneshot(request(Method::GET, "/integrations/mcp", None))
        .await?;
    assert_eq!(response.status(), 200);
    let html = to_bytes(response.into_body(), 32 * 1024).await?;
    assert!(std::str::from_utf8(&html)?.contains("VideoSim"));
    assert_eq!(
        app.clone()
            .oneshot(request(Method::GET, "/mcp", None))
            .await?
            .status(),
        404
    );

    let path = "/api/v1/devices";
    let input = json!({"name":"Test camera", "driver":"custom_sdk"});
    let mut foreign = request(Method::POST, path, Some(input.clone()));
    foreign
        .headers_mut()
        .insert(header::ORIGIN, "https://foreign.invalid".parse()?);
    assert_eq!(app.clone().oneshot(foreign).await?.status(), 403);
    let mut bad_host = request(Method::GET, path, None);
    bad_host
        .headers_mut()
        .insert(header::HOST, "foreign.invalid:8080".parse()?);
    assert_eq!(app.clone().oneshot(bad_host).await?.status(), 403);

    // Save global GB28181 settings via REST API (legacy upstream string)
    let gb_res = app
        .clone()
        .oneshot(request(
            Method::PUT,
            "/api/v1/settings/gb28181",
            Some(json!({
                "upstream": "127.0.0.1:5060",
                "platform_id": "34020000002000000001",
                "domain": "3402000000",
                "password": "secret",
                "transport": "tcp"
            })),
        ))
        .await?;
    assert_eq!(gb_res.status(), 200);
    let gb_body = body(gb_res).await;
    assert_eq!(gb_body["transport"], "tcp");
    assert_eq!(gb_body["upstream_host"], "127.0.0.1");
    assert_eq!(gb_body["upstream_port"], 5060);

    // Save with split host/port and default platform_id
    let gb_split_res = app
        .clone()
        .oneshot(request(
            Method::PUT,
            "/api/v1/settings/gb28181",
            Some(json!({
                "upstream_host": "127.0.0.1",
                "upstream_port": 5061,
                "transport": "udp"
            })),
        ))
        .await?;
    assert_eq!(gb_split_res.status(), 200);
    let gb_split = body(gb_split_res).await;
    assert_eq!(gb_split["upstream"], "127.0.0.1:5061");
    assert_eq!(gb_split["platform_id"], "34020000002000000001");

    // Upload an Annex-B H.264 file (>0 bytes) to /api/v1/media
    let sample_bytes = include_bytes!("../../sim-media/assets/sample.h264");
    let upload_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/media?filename=demo.h264")
        .header(header::HOST, "127.0.0.1:8080")
        .body(Body::from(sample_bytes.as_slice()))
        .unwrap();
    let up_res = app.clone().oneshot(upload_req).await?;
    assert_eq!(up_res.status(), 201);
    assert_eq!(body(up_res).await["frames"], 20);

    // Create ONVIF device using uploaded file & custom bitrate
    let onvif_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            path,
            Some(json!({
                "name": "ONVIF测试球机",
                "driver": "onvif",
                "config": {
                    "channels": 2,
                    "media_file": "demo.h264",
                    "fps": 15,
                    "bitrate_kbps": 1024
                }
            })),
        ))
        .await?;
    assert_eq!(onvif_res.status(), 201);
    let onvif_dev = body(onvif_res).await;
    let onvif_id = onvif_dev["id"].as_str().unwrap().to_owned();

    let started = app
        .clone()
        .oneshot(request(
            Method::POST,
            &format!("{path}/{onvif_id}/start"),
            None,
        ))
        .await?;
    assert_eq!(started.status(), 200);
    let snap = body(started).await;
    assert_eq!(snap["status"], "running");
    assert_eq!(snap["details"]["media_file"], "demo.h264");
    assert_eq!(snap["details"]["fps"], 15);

    // Fetch single device with live state
    let single_res = app
        .clone()
        .oneshot(request(Method::GET, &format!("{path}/{onvif_id}"), None))
        .await?;
    assert_eq!(single_res.status(), 200);
    assert_eq!(body(single_res).await["state"]["status"], "running");

    // Paginated list with status filter returns items + counts + live states
    let paged_res = app
        .clone()
        .oneshot(request(
            Method::GET,
            "/api/v1/devices?page=1&page_size=10&status=running",
            None,
        ))
        .await?;
    assert_eq!(paged_res.status(), 200);
    let paged = body(paged_res).await;
    assert_eq!(paged["total"], 1);
    assert_eq!(paged["running_count"], 1);
    assert_eq!(paged["counts_by_status"]["running"], 1);

    // Batch stop & delete
    let batch_stop = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/devices/batch",
            Some(json!({"action": "stop", "ids": [onvif_id]})),
        ))
        .await?;
    assert_eq!(batch_stop.status(), 200);
    assert_eq!(body(batch_stop).await["succeeded"], 1);

    let batch_del = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/devices/batch",
            Some(json!({"action": "delete", "ids": [onvif_id]})),
        ))
        .await?;
    assert_eq!(batch_del.status(), 200);
    assert_eq!(body(batch_del).await["succeeded"], 1);

    let response = app
        .clone()
        .oneshot(request(Method::POST, path, Some(input)))
        .await?;
    assert_eq!(response.status(), 201);
    let device = body(response).await;
    let id = device["id"].as_str().unwrap();
    for (action, input, field, expected) in [
        ("start", None, "status", json!("running")),
        ("actions/ping", Some(json!({})), "pings", json!(1)),
        ("stop", None, "status", json!("stopped")),
    ] {
        let result = app
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("{path}/{id}/{action}"),
                input,
            ))
            .await?;
        assert_eq!(result.status(), 200);
        assert_eq!(body(result).await[field], expected);
    }
    assert_eq!(
        app.oneshot(request(Method::DELETE, &format!("{path}/{id}"), None))
            .await?
            .status(),
        204
    );
    Ok(())
}
