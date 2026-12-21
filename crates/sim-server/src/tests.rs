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
    let platform_settings = Arc::new(RwLock::new(PlatformSettings::default()));
    let mcp_settings = Arc::new(RwLock::new(McpSettings::default()));
    let media = Arc::new(MediaLibrary::in_memory());
    let traffic = Arc::new(TrafficMeter::default());
    let mut registry = DriverRegistry::default();
    for driver in sim_proto::drivers_with_context(
        Arc::clone(&gb_settings),
        Arc::clone(&platform_settings),
        Arc::clone(&media),
        Arc::clone(&traffic),
    ) {
        registry.register(driver)?;
    }
    let engine = Arc::new(Engine::new(registry, Repository::in_memory().await?));
    let app = app(
        api::ApiState {
            engine,
            gb_settings,
            platform_settings,
            mcp_settings,
            media,
            traffic: Arc::clone(&traffic),
            settings_lock: Arc::new(tokio::sync::Mutex::new(())),
        },
        CancellationToken::new(),
        "127.0.0.1".into(),
        8080,
    );

    // Verify custom_sdk is no longer exposed in drivers list
    let drivers_res = app
        .clone()
        .oneshot(request(Method::GET, "/api/v1/drivers", None))
        .await?;
    assert_eq!(drivers_res.status(), 200);
    let drivers_list = body(drivers_res).await;
    assert!(
        !drivers_list
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == "custom_sdk")
    );
    assert!(
        drivers_list
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == "rtmp")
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
    let input = json!({"name":"Test camera", "driver":"onvif"});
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

    // Toggle MCP on and off dynamically via REST API
    let mcp_on = app
        .clone()
        .oneshot(request(
            Method::PUT,
            "/api/v1/mcp/settings",
            Some(json!({"enabled": true})),
        ))
        .await?;
    assert_eq!(mcp_on.status(), 200);
    let mcp_on_body = body(mcp_on).await;
    assert_eq!(mcp_on_body["enabled"], true);
    assert_eq!(mcp_on_body["auth_enabled"], true);
    let generated_token = mcp_on_body["token"].as_str().unwrap().to_owned();
    assert!(generated_token.len() >= 24);
    assert_eq!(
        app.clone()
            .oneshot(request(Method::POST, "/mcp", Some(json!({}))))
            .await?
            .status(),
        401
    );

    // Disable token auth while MCP remains enabled -> /mcp no longer returns 401
    let mcp_no_auth = app
        .clone()
        .oneshot(request(
            Method::PUT,
            "/api/v1/mcp/settings",
            Some(json!({"enabled": true, "auth_enabled": false})),
        ))
        .await?;
    assert_eq!(mcp_no_auth.status(), 200);
    let mcp_no_auth_body = body(mcp_no_auth).await;
    assert_eq!(mcp_no_auth_body["enabled"], true);
    assert_eq!(mcp_no_auth_body["auth_enabled"], false);
    assert_eq!(mcp_no_auth_body["token"], "");
    assert_ne!(
        app.clone()
            .oneshot(request(Method::POST, "/mcp", Some(json!({}))))
            .await?
            .status(),
        401
    );

    let mcp_off = app
        .clone()
        .oneshot(request(
            Method::PUT,
            "/api/v1/mcp/settings",
            Some(json!({"enabled": false})),
        ))
        .await?;
    assert_eq!(mcp_off.status(), 200);
    assert_eq!(body(mcp_off).await["enabled"], false);
    assert_eq!(
        app.clone()
            .oneshot(request(Method::POST, "/mcp", Some(json!({}))))
            .await?
            .status(),
        404
    );

    // Upload a >64KB Annex-B H.264 file (verifying upload bypasses 64KB default JSON body limit)
    let sample_bytes = include_bytes!("../../sim-media/assets/sample.h264");
    let mut large_sample = Vec::with_capacity(sample_bytes.len() * 6);
    for _ in 0..6 {
        large_sample.extend_from_slice(sample_bytes);
    }
    assert!(large_sample.len() > 64 * 1024);
    let upload_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/media?filename=demo.h264")
        .header(header::HOST, "127.0.0.1:8080")
        .body(Body::from(large_sample))
        .unwrap();
    let up_res = app.clone().oneshot(upload_req).await?;
    assert_eq!(up_res.status(), 201);
    let up_body = body(up_res).await;
    assert_eq!(up_body["frames"], 120);
    assert_eq!(up_body["video_codec"], "H264");
    assert_eq!(up_body["has_audio"], false);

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
    assert!(
        snap["details"]["xaddr"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );

    // Verify random ports (port=0, rtsp_port=0) were pinned into device config and stay fixed across restarts
    let bound_port = snap["details"]["port"].as_u64().unwrap();
    let bound_rtsp_port = snap["details"]["rtsp_port"].as_u64().unwrap();
    assert!(bound_port > 0);
    assert!(bound_rtsp_port > 0);

    // Connect to the ONVIF HTTP port and confirm it is tracked in snapshot.details.connections
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", bound_port as u16)).await?;
        sock.write_all(
            b"GET /onvif/device_service HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await?;
        let mut resp_buf = String::new();
        let _ = sock.read_to_string(&mut resp_buf).await;
    }

    // Configure platform IP and confirm running device snapshots immediately reflect it
    let plat_res = app
        .clone()
        .oneshot(request(
            Method::PUT,
            "/api/v1/settings/platform",
            Some(json!({"ip": "192.168.10.55"})),
        ))
        .await?;
    assert_eq!(plat_res.status(), 200);
    assert_eq!(body(plat_res).await["ip"], "192.168.10.55");

    let updated_snap_res = app
        .clone()
        .oneshot(request(
            Method::GET,
            &format!("{path}/{onvif_id}/state"),
            None,
        ))
        .await?;
    assert_eq!(updated_snap_res.status(), 200);
    let updated_snap = body(updated_snap_res).await;
    assert!(
        updated_snap["details"]["xaddr"]
            .as_str()
            .unwrap()
            .starts_with("http://192.168.10.55:")
    );
    assert!(
        updated_snap["details"]["rtsp_url"]
            .as_str()
            .unwrap()
            .starts_with("rtsp://192.168.10.55:")
    );
    assert!(
        updated_snap["details"]["connections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["ip"] == "127.0.0.1" && c["protocol"] == "ONVIF SOAP")
    );

    // Fetch single device with live state and confirm pinned ports were persisted
    let single_res = app
        .clone()
        .oneshot(request(Method::GET, &format!("{path}/{onvif_id}"), None))
        .await?;
    assert_eq!(single_res.status(), 200);
    let single = body(single_res).await;
    assert_eq!(single["state"]["status"], "running");
    assert_eq!(single["config"]["port"], bound_port);
    assert_eq!(single["config"]["rtsp_port"], bound_rtsp_port);

    // Stop and restart the device: bound ports MUST remain identical
    assert_eq!(
        app.clone()
            .oneshot(request(
                Method::POST,
                &format!("{path}/{onvif_id}/stop"),
                None,
            ))
            .await?
            .status(),
        200
    );
    let restarted = app
        .clone()
        .oneshot(request(
            Method::POST,
            &format!("{path}/{onvif_id}/start"),
            None,
        ))
        .await?;
    assert_eq!(restarted.status(), 200);
    let restarted_snap = body(restarted).await;
    assert_eq!(restarted_snap["details"]["port"], bound_port);
    assert_eq!(restarted_snap["details"]["rtsp_port"], bound_rtsp_port);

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
        (
            "actions/ptz_move",
            Some(json!({"pan": 0.5})),
            "pan",
            json!(0.5),
        ),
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
        app.clone()
            .oneshot(request(Method::DELETE, &format!("{path}/{id}"), None))
            .await?
            .status(),
        204
    );

    // Verify network interfaces endpoint
    let nics_res = app
        .clone()
        .oneshot(request(Method::GET, "/api/v1/network/interfaces", None))
        .await?;
    assert_eq!(nics_res.status(), 200);
    let nics = body(nics_res).await;
    assert!(nics.as_array().is_some_and(|arr| !arr.is_empty()));

    // Verify random ports stay pinned across stop/start/update cycles
    let onvif_pin_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            path,
            Some(json!({"name": "PinTest", "driver": "onvif"})),
        ))
        .await?;
    assert_eq!(onvif_pin_res.status(), 201);
    let pin_id = body(onvif_pin_res).await["id"].as_str().unwrap().to_owned();

    let first_start = body(
        app.clone()
            .oneshot(request(
                Method::POST,
                &format!("{path}/{pin_id}/start"),
                None,
            ))
            .await?,
    )
    .await;
    let first_http = first_start["details"]["port"].as_u64().unwrap();
    let first_rtsp = first_start["details"]["rtsp_port"].as_u64().unwrap();
    assert!(first_http > 0 && first_rtsp > 0);

    // Verify cumulative traffic persists even when no stream is currently active
    traffic.record(42, 65_536);

    // Verify overview & streams endpoints see the running device and cumulative traffic
    let ov = body(
        app.clone()
            .oneshot(request(Method::GET, "/api/v1/overview", None))
            .await?,
    )
    .await;
    assert_eq!(ov["devices"]["running"], 1);
    assert_eq!(ov["streams"]["total_bytes_sent"], 65_536);
    assert_eq!(ov["streams"]["total_frames_sent"], 42);
    let st = body(
        app.clone()
            .oneshot(request(Method::GET, "/api/v1/streams", None))
            .await?,
    )
    .await;
    assert!(st["channels"].as_array().is_some_and(|a| !a.is_empty()));
    assert_eq!(st["summary"]["total_bytes_sent"], 65_536);
    assert_eq!(st["summary"]["total_frames_sent"], 42);

    // Stop, update config without ports, and start again -> ports MUST NOT change
    let _ = app
        .clone()
        .oneshot(request(
            Method::POST,
            &format!("{path}/{pin_id}/stop"),
            None,
        ))
        .await?;
    let _ = app
        .clone()
        .oneshot(request(
            Method::PUT,
            &format!("{path}/{pin_id}"),
            Some(json!({"config": {"fps": 20}})),
        ))
        .await?;
    let second_start = body(
        app.clone()
            .oneshot(request(
                Method::POST,
                &format!("{path}/{pin_id}/start"),
                None,
            ))
            .await?,
    )
    .await;
    assert_eq!(
        second_start["details"]["port"].as_u64().unwrap(),
        first_http
    );
    assert_eq!(
        second_start["details"]["rtsp_port"].as_u64().unwrap(),
        first_rtsp
    );

    let _ = app
        .clone()
        .oneshot(request(Method::DELETE, &format!("{path}/{pin_id}"), None))
        .await?;
    Ok(())
}

#[tokio::test]
async fn channel_online_persists_across_restart_and_config_update() -> anyhow::Result<()> {
    let repo = Repository::in_memory().await?;
    let make_engine = |repo: Repository| -> anyhow::Result<Engine> {
        let mut registry = DriverRegistry::default();
        for driver in sim_proto::drivers() {
            registry.register(driver)?;
        }
        Ok(Engine::new(registry, repo))
    };

    let engine1 = make_engine(repo.clone())?;
    let rtsp_dev = engine1
        .create(sim_sdk::CreateDevice {
            name: "rtsp-16ch".into(),
            driver: "rtsp".into(),
            config: json!({ "channels": 16 }),
        })
        .await?;
    let itc_dev = engine1
        .create(sim_sdk::CreateDevice {
            name: "itc-4ch".into(),
            driver: "itc_nettv".into(),
            config: json!({ "channels": 4 }),
        })
        .await?;
    let rtmp_dev = engine1
        .create(sim_sdk::CreateDevice {
            name: "rtmp-3ch".into(),
            driver: "rtmp".into(),
            config: json!({ "target_url": "rtmp://127.0.0.1:19355/live/test", "channels": 3 }),
        })
        .await?;

    engine1.start(&rtsp_dev.id).await?;
    engine1.start(&itc_dev.id).await?;
    engine1.start(&rtmp_dev.id).await?;

    // Set 10 channels offline on the 16-channel RTSP device
    for ch in 1..=10 {
        engine1
            .action(
                &rtsp_dev.id,
                "toggle_channel_status",
                json!({ "channel": ch, "online": false }),
            )
            .await?;
    }
    // Set channels offline on ITC and RTMP devices too
    engine1
        .action(
            &itc_dev.id,
            "toggle_channel_status",
            json!({ "channel": 2, "online": false }),
        )
        .await?;
    engine1
        .action(
            &rtmp_dev.id,
            "toggle_channel_status",
            json!({ "channel": 3, "online": false }),
        )
        .await?;

    let mut expected_16 = vec![false; 10];
    expected_16.extend(vec![true; 6]);
    assert_eq!(
        engine1.snapshot(&rtsp_dev.id).await?.details["channel_online"],
        json!(expected_16)
    );

    // Simulate full app restart
    engine1.shutdown().await;

    let engine2 = make_engine(repo.clone())?;
    let (restored, total) = engine2.restore_running().await;
    assert_eq!((restored, total), (3, 3));
    assert_eq!(
        engine2.snapshot(&rtsp_dev.id).await?.details["channel_online"],
        json!(expected_16)
    );
    assert_eq!(
        engine2.snapshot(&itc_dev.id).await?.details["channel_online"],
        json!([true, false, true, true])
    );
    assert_eq!(
        engine2.snapshot(&rtmp_dev.id).await?.details["channel_online"],
        json!([true, true, false])
    );

    // Stop and restart a single device -> offline states remain
    engine2.stop(&rtsp_dev.id).await?;
    let restarted_snap = engine2.start(&rtsp_dev.id).await?;
    assert_eq!(restarted_snap.details["channel_online"], json!(expected_16));

    // Expanding channels keeps existing states and defaults new channels to online
    engine2
        .update(
            &rtsp_dev.id,
            sim_sdk::UpdateDevice {
                name: None,
                config: Some(json!({ "channels": 18 })),
            },
        )
        .await?;
    let mut expected_18 = expected_16.clone();
    expected_18.extend([true, true]);
    assert_eq!(
        engine2.snapshot(&rtsp_dev.id).await?.details["channel_online"],
        json!(expected_18)
    );

    // Restoring all channels online clears persisted offline override
    for ch in 1..=10 {
        engine2
            .action(
                &rtsp_dev.id,
                "toggle_channel_status",
                json!({ "channel": ch, "online": true }),
            )
            .await?;
    }
    engine2.stop(&rtsp_dev.id).await?;
    assert_eq!(
        engine2.start(&rtsp_dev.id).await?.details["channel_online"],
        json!(vec![true; 18])
    );

    // Deleting a device cleans up persisted channel_online entry
    engine2.delete(&itc_dev.id).await?;
    let saved_map = repo.get_setting("channel_online").await?.unwrap();
    assert!(saved_map.get(&itc_dev.id).is_none());
    assert!(saved_map.get(&rtsp_dev.id).is_none());
    assert_eq!(saved_map[&rtmp_dev.id], json!([true, true, false]));

    engine2.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bulk_create_batch_fault_and_config_import_export() -> anyhow::Result<()> {
    let gb_settings = Arc::new(RwLock::new(GbSettings::default()));
    let platform_settings = Arc::new(RwLock::new(PlatformSettings::default()));
    let mcp_settings = Arc::new(RwLock::new(McpSettings::default()));
    let media = Arc::new(MediaLibrary::in_memory());
    let traffic = Arc::new(TrafficMeter::default());
    let mut registry = DriverRegistry::default();
    for driver in sim_proto::drivers_with_context(
        Arc::clone(&gb_settings),
        Arc::clone(&platform_settings),
        Arc::clone(&media),
        Arc::clone(&traffic),
    ) {
        registry.register(driver)?;
    }
    let engine = Arc::new(Engine::new(registry, Repository::in_memory().await?));
    let app = app(
        api::ApiState {
            engine: Arc::clone(&engine),
            gb_settings: Arc::clone(&gb_settings),
            platform_settings: Arc::clone(&platform_settings),
            mcp_settings,
            media,
            traffic,
            settings_lock: Arc::new(tokio::sync::Mutex::new(())),
        },
        CancellationToken::new(),
        "127.0.0.1".into(),
        8080,
    );

    // 1. Bulk create 3 GB28181 devices with auto-incrementing 20-digit device_id
    let bulk_gb_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/devices/bulk-create",
            Some(json!({
                "name_prefix": "国标压测",
                "driver": "gb28181",
                "count": 3,
                "start_index": 1,
                "config": {
                    "device_id": "34020000001320000101",
                    "channels": 2
                }
            })),
        ))
        .await?;
    assert_eq!(bulk_gb_res.status(), 201);
    let bulk_gb = body(bulk_gb_res).await;
    assert_eq!(bulk_gb["created"].as_array().unwrap().len(), 3);
    assert_eq!(bulk_gb["created"][0]["name"], "国标压测-01");
    assert_eq!(
        bulk_gb["created"][0]["config"]["device_id"],
        "34020000001320000101"
    );
    assert_eq!(
        bulk_gb["created"][1]["config"]["device_id"],
        "34020000001320000102"
    );
    assert_eq!(
        bulk_gb["created"][2]["config"]["device_id"],
        "34020000001320000103"
    );

    // 2. Bulk create 2 RTSP devices with auto_start=true and apply batch fault injection
    let bulk_rtsp_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/devices/bulk-create",
            Some(json!({
                "name_prefix": "RTSP压测",
                "driver": "rtsp",
                "count": 2,
                "auto_start": true,
                "config": { "port": 0, "channels": 2 }
            })),
        ))
        .await?;
    assert_eq!(bulk_rtsp_res.status(), 201);
    let bulk_rtsp = body(bulk_rtsp_res).await;
    assert_eq!(bulk_rtsp["started"], 2);
    let rtsp_ids: Vec<String> = bulk_rtsp["created"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_owned())
        .collect();

    let batch_fault_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/devices/batch",
            Some(json!({
                "action": "set_fault_profile",
                "ids": rtsp_ids,
                "params": {
                    "enabled": true,
                    "packet_loss_pct": 5.0,
                    "delay_ms": 80
                }
            })),
        ))
        .await?;
    assert_eq!(batch_fault_res.status(), 200);
    let batch_fault = body(batch_fault_res).await;
    assert_eq!(batch_fault["succeeded"], 2);
    let snap = engine.snapshot(&rtsp_ids[0]).await?;
    assert_eq!(snap.details["fault_active"], true);
    assert_eq!(snap.details["fault"]["delay_ms"], 80);

    // 3. Export bundle (including settings)
    let set_pf = app
        .clone()
        .oneshot(request(
            Method::PUT,
            "/api/v1/settings/platform",
            Some(json!({ "ip": "192.168.100.88" })),
        ))
        .await?;
    assert_eq!(set_pf.status(), 200);

    let export_res = app
        .clone()
        .oneshot(request(Method::GET, "/api/v1/export", None))
        .await?;
    assert_eq!(export_res.status(), 200);
    let bundle = body(export_res).await;
    assert_eq!(bundle["version"], 1);
    assert_eq!(bundle["devices"].as_array().unwrap().len(), 5);
    assert_eq!(bundle["platform"]["ip"], "192.168.100.88");

    // 4. Invalid replace import must NOT wipe existing devices
    let bad_replace = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/import",
            Some(json!({
                "mode": "replace",
                "include_settings": false,
                "bundle": {
                    "version": 1,
                    "devices": [
                        { "name": "坏设备", "driver": "unknown_driver", "config": {} }
                    ]
                }
            })),
        ))
        .await?;
    assert_eq!(bad_replace.status(), 422);
    assert_eq!(engine.list().await?.len(), 5);

    // 5. Valid replace import replaces devices & updates platform settings
    let mut modified_bundle = bundle.clone();
    modified_bundle["platform"]["ip"] = json!("10.20.30.40");
    modified_bundle["devices"] = json!([
        { "name": "导入相机A", "driver": "rtsp", "config": { "port": 0 } }
    ]);
    let replace_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/import",
            Some(json!({
                "mode": "replace",
                "include_settings": true,
                "bundle": modified_bundle
            })),
        ))
        .await?;
    assert_eq!(replace_res.status(), 200);
    let replace_json = body(replace_res).await;
    assert_eq!(replace_json["deleted"], 5);
    assert_eq!(replace_json["created"], 1);
    assert_eq!(replace_json["settings_updated"], true);
    assert_eq!(platform_settings.read().unwrap().ip, "10.20.30.40");
    assert_eq!(engine.list().await?.len(), 1);

    // 6. Merge import appends without deleting
    let merge_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/import",
            Some(json!({
                "mode": "merge",
                "include_settings": false,
                "bundle": {
                    "version": 1,
                    "devices": [
                        { "name": "合并相机B", "driver": "onvif", "config": { "port": 0, "discovery_enabled": false } }
                    ]
                }
            })),
        ))
        .await?;
    assert_eq!(merge_res.status(), 200);
    let merge_json = body(merge_res).await;
    assert_eq!(merge_json["deleted"], 0);
    assert_eq!(merge_json["created"], 1);
    assert_eq!(engine.list().await?.len(), 2);

    engine.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn settings_upsert_concurrency_large_import_media_404_and_channel_matching()
-> anyhow::Result<()> {
    let repo = Repository::in_memory().await?;
    // #7: Concurrent set_setting upserts on the same key must not trigger PK conflict
    let mut upsert_tasks = Vec::new();
    for i in 0..16 {
        let r = repo.clone();
        upsert_tasks.push(tokio::spawn(async move {
            r.set_setting("concurrent_key", json!({"seq": i})).await
        }));
    }
    for task in upsert_tasks {
        task.await??;
    }
    assert!(repo.get_setting("concurrent_key").await?.is_some());

    let gb_settings = Arc::new(RwLock::new(GbSettings::default()));
    let platform_settings = Arc::new(RwLock::new(PlatformSettings::default()));
    let mcp_settings = Arc::new(RwLock::new(McpSettings::default()));
    let media = Arc::new(MediaLibrary::in_memory());
    let traffic = Arc::new(TrafficMeter::default());
    let mut registry = DriverRegistry::default();
    for driver in sim_proto::drivers_with_context(
        Arc::clone(&gb_settings),
        Arc::clone(&platform_settings),
        Arc::clone(&media),
        Arc::clone(&traffic),
    ) {
        registry.register(driver)?;
    }
    let engine = Arc::new(Engine::new(registry, repo));
    let app = app(
        api::ApiState {
            engine: Arc::clone(&engine),
            gb_settings: Arc::clone(&gb_settings),
            platform_settings: Arc::clone(&platform_settings),
            mcp_settings: Arc::clone(&mcp_settings),
            media,
            traffic,
            settings_lock: Arc::new(tokio::sync::Mutex::new(())),
        },
        CancellationToken::new(),
        "127.0.0.1".into(),
        8080,
    );

    // #13: Deleting a nonexistent media file returns 404 with "媒体文件不存在"
    let del_media = app
        .clone()
        .oneshot(request(
            Method::DELETE,
            "/api/v1/media/not-exist.h264",
            None,
        ))
        .await?;
    assert_eq!(del_media.status(), 404);
    assert_eq!(body(del_media).await["error"], "媒体文件不存在");

    // #10: /api/v1/import and /api/v1/devices/batch accept >64 KiB JSON payloads
    let mut many_devices = Vec::new();
    for i in 0..700 {
        many_devices.push(json!({
            "name": format!("import-device-padding-long-name-{i:04}"),
            "driver": "rtsp",
            "config": { "port": 0, "channels": 1 }
        }));
    }
    let large_import_payload = json!({
        "mode": "replace",
        "include_settings": false,
        "bundle": {
            "version": 1,
            "devices": many_devices,
        }
    });
    assert!(large_import_payload.to_string().len() > 64 * 1024);
    let large_import_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/import",
            Some(large_import_payload),
        ))
        .await?;
    assert_eq!(large_import_res.status(), 200);
    assert_eq!(body(large_import_res).await["created"], 700);

    // Large /api/v1/devices/batch payload (>64 KiB of ids)
    let all_ids: Vec<String> = engine.list().await?.into_iter().map(|d| d.id).collect();
    let mut padded_ids = all_ids.clone();
    while serde_json::to_string(&padded_ids)?.len() <= 64 * 1024 {
        padded_ids.push(uuid::Uuid::new_v4().to_string());
    }
    let large_batch_res = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/devices/batch",
            Some(json!({ "action": "delete", "ids": padded_ids })),
        ))
        .await?;
    assert_eq!(large_batch_res.status(), 200);
    assert_eq!(body(large_batch_res).await["succeeded"], 700);

    // #10: replace mode rejects > MAX_DEVICES with 409 without wiping existing devices
    let keep = engine
        .create(sim_sdk::CreateDevice {
            name: "keep-me".into(),
            driver: "rtsp".into(),
            config: json!({ "port": 0 }),
        })
        .await?;
    let too_many: Vec<Value> = (0..=sim_engine::MAX_DEVICES)
        .map(|i| json!({ "name": format!("d-{i}"), "driver": "rtsp", "config": { "port": 0 } }))
        .collect();
    let over_limit = app
        .clone()
        .oneshot(request(
            Method::POST,
            "/api/v1/import",
            Some(json!({
                "mode": "replace",
                "include_settings": false,
                "bundle": { "version": 1, "devices": too_many }
            })),
        ))
        .await?;
    assert_eq!(over_limit.status(), 409);
    assert_eq!(engine.list().await?.len(), 1);
    engine.delete(&keep.id).await?;

    // #11: Concurrent platform settings updates keep DB and memory in sync
    let mut setting_tasks = Vec::new();
    for i in 1..=10 {
        let app_clone = app.clone();
        setting_tasks.push(tokio::spawn(async move {
            let res = app_clone
                .oneshot(request(
                    Method::PUT,
                    "/api/v1/settings/platform",
                    Some(json!({ "ip": format!("10.0.0.{i}") })),
                ))
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
        }));
    }
    for task in setting_tasks {
        task.await?;
    }
    let mem_ip = platform_settings.read().unwrap().ip.clone();
    let db_val = engine
        .get_setting(api::PLATFORM_SETTINGS_KEY)
        .await?
        .unwrap();
    assert_eq!(db_val["ip"].as_str(), Some(mem_ip.as_str()));

    // #12: Stopped-state channel extraction alignment for GB28181, RTMP, and ONVIF
    engine
        .create(sim_sdk::CreateDevice {
            name: "gb-stopped".into(),
            driver: "gb28181".into(),
            config: json!({ "device_id": "34020000001110000005", "channels": 2 }),
        })
        .await?;
    engine
        .create(sim_sdk::CreateDevice {
            name: "rtmp-stopped".into(),
            driver: "rtmp".into(),
            config: json!({ "target_url": "rtmp://127.0.0.1:1935/live/cam?token=xyz", "channels": 2 }),
        })
        .await?;
    engine
        .create(sim_sdk::CreateDevice {
            name: "onvif-stopped".into(),
            driver: "onvif".into(),
            config: json!({ "port": 8081, "rtsp_port": 0, "channels": 1, "discovery_enabled": false }),
        })
        .await?;

    let streams_body = body(
        app.clone()
            .oneshot(request(Method::GET, "/api/v1/streams", None))
            .await?,
    )
    .await;
    let channels = streams_body["channels"].as_array().unwrap();
    let gb_eps: Vec<&str> = channels
        .iter()
        .filter(|c| c["device_name"] == "gb-stopped")
        .map(|c| c["endpoint"].as_str().unwrap())
        .collect();
    assert_eq!(gb_eps, vec!["34020000001320000005", "34020000001320000006"]);

    let rtmp_eps: Vec<&str> = channels
        .iter()
        .filter(|c| c["device_name"] == "rtmp-stopped")
        .map(|c| c["endpoint"].as_str().unwrap())
        .collect();
    assert_eq!(
        rtmp_eps,
        vec![
            "rtmp://127.0.0.1:1935/live/cam_ch1?token=xyz",
            "rtmp://127.0.0.1:1935/live/cam_ch2?token=xyz",
        ]
    );

    let onvif_ep = channels
        .iter()
        .find(|c| c["device_name"] == "onvif-stopped")
        .unwrap()["endpoint"]
        .as_str()
        .unwrap();
    assert_eq!(onvif_ep, "待启动分配");

    // #12: RTSP active stream prefix matching (including /sub, excluding empty & ch10)
    assert!(!api::rtsp_stream_matches_channel(
        "rtsp://127.0.0.1:554/live/ch1",
        0,
        ""
    ));
    assert!(api::rtsp_stream_matches_channel(
        "rtsp://127.0.0.1:554/live/ch1",
        0,
        "/live/ch1"
    ));
    assert!(api::rtsp_stream_matches_channel(
        "rtsp://127.0.0.1:554/live/ch1",
        0,
        "/live/ch1/sub"
    ));
    assert!(!api::rtsp_stream_matches_channel(
        "rtsp://127.0.0.1:554/live/ch1",
        0,
        "/live/ch10"
    ));
    assert!(api::rtsp_stream_matches_channel(
        "rtsp://127.0.0.1:554/live/ch1",
        0,
        "/live/sub"
    ));
    assert!(!api::rtsp_stream_matches_channel(
        "rtsp://127.0.0.1:554/live/ch2",
        1,
        "/live/sub"
    ));
    assert!(api::rtsp_stream_matches_channel(
        "rtsp://127.0.0.1:554/unicast/c1/s0/live",
        0,
        "/unicast/c1/s1/live"
    ));
    assert!(!api::rtsp_stream_matches_channel(
        "rtsp://127.0.0.1:554/unicast/c1/s0/live",
        0,
        "/unicast/c10/s0/live"
    ));

    engine.shutdown().await;
    Ok(())
}
