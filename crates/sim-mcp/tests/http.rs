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

    // Delete ITC device via MCP
    assert_ne!(
        call("delete_device", json!({"id": id})).await?.is_error,
        Some(true)
    );

    // Verify Uniview simulate_uniview_event default real photos, include_image=false, and auto events.
    let uv_created = call(
        "create_device",
        json!({
            "name": "MCP宇视设备",
            "driver": "uniview",
            "config": { "port": 0, "rtsp_port": 0, "channels": 1 }
        }),
    )
    .await?;
    assert_ne!(uv_created.is_error, Some(true), "{uv_created:?}");
    let uv_id = uv_created.structured_content.unwrap()["data"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(
        call("start_device", json!({"id": uv_id})).await?.is_error,
        Some(true)
    );

    let uv_struct = call(
        "simulate_uniview_event",
        json!({"id": uv_id, "event_type": "structure"}),
    )
    .await?;
    assert_ne!(uv_struct.is_error, Some(true), "{uv_struct:?}");
    let uv_struct_data = uv_struct.structured_content.unwrap()["data"].clone();
    assert_eq!(uv_struct_data["payload"]["StructureInfo"]["ImageNum"], 5);

    let uv_no_img = call(
        "simulate_uniview_event",
        json!({"id": uv_id, "event_type": "structure", "include_image": false}),
    )
    .await?;
    assert_ne!(uv_no_img.is_error, Some(true), "{uv_no_img:?}");
    let uv_no_img_data = uv_no_img.structured_content.unwrap()["data"].clone();
    assert_eq!(uv_no_img_data["payload"]["StructureInfo"]["ImageNum"], 0);

    let uv_auto = call(
        "start_auto_events",
        json!({
            "id": uv_id,
            "events": ["conflagration"],
            "interval_ms": 500,
            "include_image": false,
            "max_count": 1
        }),
    )
    .await?;
    assert_ne!(uv_auto.is_error, Some(true), "{uv_auto:?}");
    assert_eq!(
        uv_auto.structured_content.unwrap()["data"]["include_image"],
        false
    );
    assert_ne!(
        call("stop_auto_events", json!({"id": uv_id}))
            .await?
            .is_error,
        Some(true)
    );

    assert_ne!(
        call("delete_device", json!({"id": uv_id})).await?.is_error,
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

#[tokio::test]
async fn mcp_enforces_security_isolation_and_password_redaction() -> anyhow::Result<()> {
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

    // Verify bulk_create_devices description mentions target_url instead of stream_key
    let tools = client.list_all_tools().await?;
    let bulk_tool = tools
        .iter()
        .find(|t| t.name == "bulk_create_devices")
        .expect("bulk_create_devices tool exists");
    let desc = bulk_tool.description.as_deref().unwrap_or("");
    assert!(
        desc.contains("target_url"),
        "unexpected description: {desc}"
    );
    assert!(
        !desc.contains("stream_key"),
        "unexpected description: {desc}"
    );

    let preview = call(
        "validate_device",
        json!({"name":"  test  ", "driver":"rtsp"}),
    )
    .await?;
    assert_eq!(preview.structured_content.unwrap()["data"]["name"], "test");
    for config in [json!({"channels":0}), json!({"media_file":"../unsafe"})] {
        let preview = call(
            "validate_device",
            json!({"name":"test", "driver":"rtsp", "config":config}),
        )
        .await?;
        assert_eq!(preview.is_error, Some(true));
    }
    assert!(engine.list().await?.is_empty());

    // 1. Reject GB28181 restricted fields in create_device and bulk_create_devices
    for (field, val) in [
        ("upstream", json!("127.0.0.1:5060")),
        ("upstream_host", json!("127.0.0.1")),
        ("upstream_port", json!(5060)),
        ("media_port_min", json!(30000)),
        ("media_port_max", json!(30100)),
        ("password", json!("supersecret")),
    ] {
        let mut cfg = serde_json::Map::new();
        cfg.insert("device_id".into(), json!("34020000001320000001"));
        cfg.insert(field.into(), val.clone());
        let res = call(
            "create_device",
            json!({"name": "gb-bad", "driver": "gb28181", "config": Value::Object(cfg.clone())}),
        )
        .await?;
        assert_eq!(res.is_error, Some(true), "expected error for gb {field}");

        let bulk = call(
            "bulk_create_devices",
            json!({"name_prefix": "gb-bad", "driver": "gb28181", "count": 1, "config": Value::Object(cfg)}),
        )
        .await?;
        assert_eq!(
            bulk.is_error,
            Some(true),
            "expected bulk error for gb {field}"
        );
    }

    // Create a valid GB28181 device, then reject restricted field in update_device
    let gb_ok = call(
        "create_device",
        json!({"name": "gb-ok", "driver": "gb28181", "config": {"device_id": "34020000001320000009"}}),
    )
    .await?;
    assert_ne!(gb_ok.is_error, Some(true), "{gb_ok:?}");
    let gb_id = gb_ok.structured_content.unwrap()["data"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let gb_upd_bad = call(
        "update_device",
        json!({"id": gb_id, "config": {"device_id": "34020000001320000009", "upstream": "10.0.0.1:5060"}}),
    )
    .await?;
    assert_eq!(gb_upd_bad.is_error, Some(true));

    // 2. Reject path traversal / separators / drive prefix in media_file, sub_media_file, channel_media
    for bad_path in ["/etc/passwd", "../secret.mp4", r"C:\evil.h264", "sub/a.mp4"] {
        let res = call(
            "create_device",
            json!({"name": "rtsp-bad", "driver": "rtsp", "config": {"media_file": bad_path}}),
        )
        .await?;
        assert_eq!(
            res.is_error,
            Some(true),
            "expected error for media_file={bad_path}"
        );

        let sub_res = call(
            "create_device",
            json!({"name": "rtsp-bad-sub", "driver": "rtsp", "config": {"sub_media_file": bad_path}}),
        )
        .await?;
        assert_eq!(sub_res.is_error, Some(true));

        let ch_res = call(
            "create_device",
            json!({
                "name": "rtsp-bad-ch",
                "driver": "rtsp",
                "config": {"channel_media": [{"channel": 1, "media_file": bad_path}]}
            }),
        )
        .await?;
        assert_eq!(ch_res.is_error, Some(true));
    }

    // 3. Create & start an RTSP device with password; reject switch_media with unsafe path
    let rtsp_ok = call(
        "create_device",
        json!({
            "name": "rtsp-auth",
            "driver": "rtsp",
            "config": {"channels":3, "auth_mode": "basic", "username": "admin", "password": "plain-password-123"}
        }),
    )
    .await?;
    assert_ne!(rtsp_ok.is_error, Some(true), "{rtsp_ok:?}");
    let rtsp_data = rtsp_ok.structured_content.unwrap()["data"].clone();
    let rtsp_id = rtsp_data["id"].as_str().unwrap().to_owned();
    assert_eq!(rtsp_data["config"]["password"], "***");

    assert_ne!(
        call("start_device", json!({"id": rtsp_id})).await?.is_error,
        Some(true)
    );
    let switch_bad = call(
        "invoke_device_action",
        json!({"id": rtsp_id, "action": "switch_media", "params": {"media_file": "../etc/passwd"}}),
    )
    .await?;
    assert_eq!(switch_bad.is_error, Some(true));
    for (tool, args) in [
        ("switch_media", json!({"params":{"media_file":"../unsafe"}})),
        ("switch_media", json!({"params":{"fps":61}})),
        ("set_channel_online", json!({"channel":0,"online":false})),
        ("list_streams", json!({"channel":0})),
        (
            "set_fault_profile",
            json!({"params":{"packet_loss_pct":51}}),
        ),
        ("stop_stream", json!({"call_id":" "})),
    ] {
        let mut request = args;
        request["id"] = json!(rtsp_id);
        assert_eq!(call(tool, request).await?.is_error, Some(true), "{tool}");
    }

    for channels in [json!([]), json!([1, 0]), json!([1, 4]), json!([1, 1])] {
        let reply = call(
            "batch_set_channel_online",
            json!({"id":rtsp_id, "channels":channels, "online":false}),
        )
        .await?;
        assert_eq!(reply.is_error, Some(true), "{reply:?}");
    }
    assert_eq!(
        engine.snapshot(&rtsp_id).await?.details["channel_online"],
        json!([true, true, true])
    );
    let batch = call(
        "batch_set_channel_online",
        json!({"id":rtsp_id,"channels":[1,3],"online":false}),
    )
    .await?;
    let result = &batch.structured_content.unwrap()["data"];
    assert_eq!(result["succeeded"], json!([1, 3]));
    assert_eq!(result["failed"], json!([]));
    assert_eq!(
        engine.get_setting("channel_online").await?.unwrap()[&rtsp_id],
        json!([false, true, false])
    );
    engine.stop(&rtsp_id).await?;
    let stopped = call("list_channels", json!({"id":rtsp_id})).await?;
    assert_eq!(stopped.structured_content.unwrap()["data"]["total"], 0);
    engine.start(&rtsp_id).await?;
    let page = call(
        "list_channels",
        json!({"driver":"rtsp","online":false,"page":2,"page_size":1}),
    )
    .await?;
    let page = &page.structured_content.unwrap()["data"];
    assert_eq!(page["total"], 2);
    assert_eq!(page["total_pages"], 2);
    assert_eq!(
        page["items"],
        json!([{
            "device_id":rtsp_id,"device_name":"rtsp-auth","driver":"rtsp",
            "channel":3,"channel_id":null,"online":false,"active_streams":0
        }])
    );

    let search = call(
        "search_devices",
        json!({"driver":"rtsp","status":"running","q":"AUTH"}),
    )
    .await?;
    let data = &search.structured_content.unwrap()["data"];
    assert_eq!(data["total"], 1);
    assert_eq!(data["items"][0]["id"], rtsp_id);
    assert!(data["items"][0].get("config").is_none());
    let hidden = call("search_devices", json!({"q":"plain-password-123"})).await?;
    assert_eq!(hidden.structured_content.unwrap()["data"]["total"], 0);
    let page = call("search_devices", json!({"page":999,"page_size":1})).await?;
    let data = &page.structured_content.unwrap()["data"];
    assert_eq!(data["total"], 2);
    assert_eq!(data["page"], 2);
    assert_eq!(data["items"].as_array().unwrap().len(), 1);
    for uri in ["videosim://overview", "videosim://media"] {
        let res = client
            .read_resource(ReadResourceRequestParams::new(uri))
            .await?;
        assert!(!serde_json::to_string(&res.contents)?.contains("plain-password-123"));
    }

    // 4. Verify password redaction across get_device, list_devices, and videosim://devices resource
    let fetched = call("get_device", json!({"id": rtsp_id})).await?;
    assert_ne!(fetched.is_error, Some(true));
    assert_eq!(
        fetched.structured_content.unwrap()["data"]["config"]["password"],
        "***"
    );

    let listed = call("list_devices", json!({})).await?;
    assert_ne!(listed.is_error, Some(true));
    let listed_arr = listed.structured_content.unwrap()["data"]
        .as_array()
        .unwrap()
        .clone();
    let found = listed_arr.iter().find(|d| d["id"] == rtsp_id).unwrap();
    assert_eq!(found["config"]["password"], "***");

    let resource = client
        .read_resource(ReadResourceRequestParams::new("videosim://devices"))
        .await?;
    let resource_text = serde_json::to_string(&resource.contents)?;
    assert!(!resource_text.contains("plain-password-123"));
    assert!(resource_text.contains("***"));

    // Underlying engine DB still retains the real password
    assert_eq!(
        engine.get_with_state(&rtsp_id).await?.config["password"],
        "plain-password-123"
    );

    engine.shutdown().await;
    client.cancel().await?;
    stop.cancel();
    server.await??;
    Ok(())
}
