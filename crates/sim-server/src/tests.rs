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
    serde_json::from_slice(&to_bytes(response.into_body(), 32 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn embedded_console_and_rest_lifecycle() -> anyhow::Result<()> {
    let mut registry = DriverRegistry::default();
    registry.register(Arc::new(TemplateDriver))?;
    let engine = Arc::new(Engine::new(registry, Repository::in_memory().await?));
    let app = app(
        engine,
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
