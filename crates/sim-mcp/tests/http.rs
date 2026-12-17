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

    // Update & delete device via MCP
    let updated = call("update_device", json!({"id": id, "name": "Camera-Renamed"})).await?;
    assert_ne!(updated.is_error, Some(true), "{updated:?}");
    assert_eq!(
        updated.structured_content.unwrap()["data"]["name"],
        "Camera-Renamed"
    );

    let deleted = call("delete_device", json!({"id": id})).await?;
    assert_ne!(deleted.is_error, Some(true), "{deleted:?}");
    assert!(engine.list().await?.is_empty());

    // SDK event catalog & schema tools + resource
    let events_res = call("list_sdk_events", json!({})).await?;
    assert_ne!(events_res.is_error, Some(true), "{events_res:?}");
    let events_data = events_res.structured_content.unwrap()["data"].clone();
    assert_eq!(events_data["sdk_version"], "lib-msvc-new-1216");
    assert_eq!(events_data["total_events"], 95);

    let schema_res = call("get_sdk_event_schema", json!({"event_type": "region_stay"})).await?;
    assert_ne!(schema_res.is_error, Some(true), "{schema_res:?}");
    let schema_data = schema_res.structured_content.unwrap()["data"].clone();
    assert_eq!(schema_data["command_hex"], "0x3048");
    assert_eq!(
        schema_data["schema"]["struct_name"],
        "NET_AlarmRegionStayInfo_S"
    );

    let sdk_resource = client
        .read_resource(ReadResourceRequestParams::new("videosim://sdk-events"))
        .await?;
    assert_eq!(sdk_resource.contents.len(), 1);

    client.cancel().await?;
    stop.cancel();
    server.await??;
    Ok(())
}

#[tokio::test]
async fn mcp_simulates_itc_events_with_custom_fields_and_local_photo() -> anyhow::Result<()> {
    let mut registry = DriverRegistry::default();
    for drv in sim_proto::drivers() {
        registry.register(drv)?;
    }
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
    let config = StreamableHttpClientTransportConfig::with_uri(uri).auth_header(TOKEN);
    let client = ClientConfig::default()
        .serve(StreamableHttpClientTransport::with_client(http, config))
        .await?;
    let call = |name: &'static str, args: Value| {
        client.call_tool(
            CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone()),
        )
    };

    // Create & start an ItcNetTVSDK device via MCP
    let created = call(
        "create_device",
        json!({"name": "ITC-MCP", "driver": "itc_nettv", "config": {"channels": 2}}),
    )
    .await?;
    assert_ne!(created.is_error, Some(true), "{created:?}");
    let id = created.structured_content.unwrap()["data"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(
        call("start_device", json!({"id": id})).await?.is_error,
        Some(true)
    );

    // Upload the contents of a one-pixel JPEG; HTTP never reads a server-local path.
    let jpg = concat!(
        "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0a",
        "HBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAA",
        "AAAAAAAAAAAAAP/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AP//Z"
    );
    let rejected = call(
        "simulate_event",
        json!({"id": id, "event_type": "shelf_placement", "panorama_image_path": "photo.jpg"}),
    )
    .await;
    assert!(rejected.is_err() || rejected?.is_error == Some(true));

    let sim_res = call(
        "simulate_event",
        json!({
            "id": id,
            "event_type": "shelf_placement",
            "channel": 2,
            "panorama_image_base64": format!("data:image/jpeg;base64,{jpg}"),
            "fields": {
                "OutOfStock": [{
                    "RuleID": 3,
                    "PointX": [10.0, 200.0, 200.0, 10.0],
                    "PointY": [20.0, 20.0, 180.0, 180.0],
                    "Category": "可乐"
                }]
            }
        }),
    )
    .await?;
    assert_ne!(sim_res.is_error, Some(true), "{sim_res:?}");
    let sim_data = sim_res.structured_content.unwrap()["data"].clone();
    assert_eq!(sim_data["command_hex"], "0x3049");
    assert_eq!(sim_data["has_image"], true);
    assert_eq!(
        sim_data["payload_preview"]["AlarmInfo"]["PanoramaImgLen"],
        159
    );
    assert_eq!(
        sim_data["payload_preview"]["AlarmInfo"]["OutOfStockCount"],
        1
    );
    assert_eq!(
        sim_data["payload_preview"]["AlarmInfo"]["OutOfStock"][0]["Category"],
        "可乐"
    );

    // Simulate classroom counters event (0x6200)
    let cls_res = call(
        "simulate_event",
        json!({
            "id": id,
            "event_type": "classroom_stats_counters",
            "fields": { "PresentNum": 38, "StuAttentionPct": 91 }
        }),
    )
    .await?;
    assert_ne!(cls_res.is_error, Some(true), "{cls_res:?}");
    let cls_data = cls_res.structured_content.unwrap()["data"].clone();
    assert_eq!(cls_data["command_hex"], "0x6200");
    assert_eq!(cls_data["payload_preview"]["AlarmInfo"]["PresentNum"], 38);
    assert_eq!(
        cls_data["payload_preview"]["AlarmInfo"]["StuAttentionPct"],
        91
    );

    // Delete device via MCP
    assert_ne!(
        call("delete_device", json!({"id": id})).await?.is_error,
        Some(true)
    );
    assert!(engine.list().await?.is_empty());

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
