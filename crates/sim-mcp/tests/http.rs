use rmcp::{
    ServiceExt,
    model::{CallToolRequestParams, ClientConfig, ReadResourceRequestParams},
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use sim_db::Repository;
use sim_engine::Engine;
use sim_sdk::{DriverRegistry, TemplateDriver};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "integration-test-only-token";

#[tokio::test]
async fn authenticated_agent_uses_the_live_engine() -> anyhow::Result<()> {
    let mut registry = DriverRegistry::default();
    registry.register(Arc::new(TemplateDriver))?;
    let engine = Arc::new(Engine::new(registry, Repository::in_memory().await?));
    let stop = CancellationToken::new();
    let app = sim_mcp::http_routes(engine.clone(), TOKEN, stop.clone(), "127.0.0.1");
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let uri = format!("http://{}/mcp", listener.local_addr()?);
    let server = tokio::spawn(
        axum::serve(listener, app)
            .with_graceful_shutdown(stop.clone().cancelled_owned())
            .into_future(),
    );

    let http = reqwest::Client::builder().no_proxy().build()?;
    assert_eq!(http.post(&uri).send().await?.status(), 401);
    assert_eq!(
        http.post(&uri)
            .bearer_auth(TOKEN)
            .header("Origin", "https://untrusted.invalid")
            .send()
            .await?
            .status(),
        403
    );
    let config = StreamableHttpClientTransportConfig::with_uri(uri).auth_header(TOKEN);
    let client = ClientConfig::default()
        .serve(StreamableHttpClientTransport::with_client(http, config))
        .await?;
    assert!(
        client
            .list_all_tools()
            .await?
            .iter()
            .any(|tool| tool.name == "create_device")
    );
    let call = |name: &'static str, args: Value| {
        client.call_tool(
            CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone()),
        )
    };
    let created = call(
        "create_device",
        json!({"name":"Camera", "driver":"custom_sdk"}),
    )
    .await?;
    assert_ne!(created.is_error, Some(true), "{created:?}");
    let db_record = engine.list().await?.pop().expect("MCP persisted a device");
    let id = db_record.id.as_str();
    let created_body = created.structured_content.expect("MCP returned data");
    assert_eq!(created_body["data"]["id"], id);
    assert_ne!(
        call("start_device", json!({"id":id})).await?.is_error,
        Some(true)
    );
    assert_eq!(engine.snapshot(id).await?.status, "running");
    assert_ne!(
        call("invoke_device_action", json!({"id":id, "action":"ping"}))
            .await?
            .is_error,
        Some(true)
    );
    assert_eq!(engine.snapshot(id).await?.details["pings"], 1);
    assert_eq!(
        call("invoke_device_action", json!({"id":id, "action":"unknown"}))
            .await?
            .is_error,
        Some(true)
    );
    assert_eq!(
        client
            .read_resource(ReadResourceRequestParams::new("videosim://devices"))
            .await?
            .contents
            .len(),
        1
    );
    assert_ne!(
        call("stop_device", json!({"id":id})).await?.is_error,
        Some(true)
    );
    assert_eq!(engine.snapshot(id).await?.status, "stopped");
    client.cancel().await?;
    stop.cancel();
    server.await??;
    Ok(())
}

#[tokio::test]
async fn mcp_allows_requests_when_token_auth_disabled() -> anyhow::Result<()> {
    let mut registry = DriverRegistry::default();
    registry.register(Arc::new(TemplateDriver))?;
    let engine = Arc::new(Engine::new(registry, Repository::in_memory().await?));
    let stop = CancellationToken::new();
    let settings = Arc::new(std::sync::RwLock::new(sim_sdk::McpSettings {
        enabled: true,
        auth_enabled: false,
        token: String::new(),
    }));
    let app = sim_mcp::http_routes_dynamic(engine, settings, stop.clone(), "127.0.0.1");
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let uri = format!("http://{}/mcp", listener.local_addr()?);
    let server = tokio::spawn(
        axum::serve(listener, app)
            .with_graceful_shutdown(stop.clone().cancelled_owned())
            .into_future(),
    );

    let http = reqwest::Client::builder().no_proxy().build()?;
    let config = StreamableHttpClientTransportConfig::with_uri(uri);
    let client = ClientConfig::default()
        .serve(StreamableHttpClientTransport::with_client(http, config))
        .await?;
    assert!(
        client
            .list_all_tools()
            .await?
            .iter()
            .any(|tool| tool.name == "list_devices")
    );
    client.cancel().await?;
    stop.cancel();
    server.await??;
    Ok(())
}
