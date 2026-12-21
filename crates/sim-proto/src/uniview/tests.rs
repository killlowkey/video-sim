use std::time::Duration;

use axum::{Json, Router, extract::State, http::Method, routing::post};
use rsa::pkcs1v15::EncryptingKey;
use rsa::traits::RandomizedEncryptor;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};

use super::*;
use crate::rtsp::{md5_hex, parse_digest_params};

const PREFIX: &str = "/LAPI/V1.0";
const STREAM: &str = "/Channels/0/Media/Video/Streams";
const SUBSCRIBE: &str = "/System/Event/Subscription";

async fn start(channels: u16) -> (Box<dyn DeviceInstance>, Client) {
    let driver = crate::drivers()
        .into_iter()
        .find(|d| d.descriptor().id == "uniview")
        .unwrap();
    let instance = driver
        .start(DeviceSpec {
            id: "uniview-test".into(),
            name: "Uniview test".into(),
            driver: "uniview".into(),
            config: json!({"channels": channels}),
        })
        .await
        .unwrap();
    let client = Client {
        http: reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
        base: instance.snapshot().await.details["api_url"]
            .as_str()
            .unwrap()
            .to_owned(),
        username: "admin".into(),
        password: "admin".into(),
        cookie: None,
    };
    (instance, client)
}

struct Client {
    http: reqwest::Client,
    base: String,
    username: String,
    password: String,
    cookie: Option<String>,
}

impl Client {
    async fn call_with(
        &self,
        username: &str,
        password: &str,
        method: Method,
        target: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let url = format!("{}{target}", self.base);
        let challenge = self
            .http
            .request(method.clone(), &url)
            .send()
            .await
            .unwrap();
        assert_eq!(challenge.status().as_u16(), 401);
        let challenge = challenge.headers()["www-authenticate"]
            .to_str()
            .unwrap()
            .to_owned();
        let authorization = digest(&challenge, username, password, method.as_str(), target);
        let mut req = self
            .http
            .request(method, url)
            .header("Authorization", authorization);
        if let Some(cookie) = &self.cookie {
            req = req.header("Cookie", cookie);
        }
        if let Some(body) = body {
            req = req
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        let data: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        assert_eq!(data["Response"]["ResponseURL"], target);
        assert_eq!(
            data["Response"]["ResponseCode"],
            if status == 200 { 0 } else { -1 }
        );
        (status, data["Response"]["Data"].clone())
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let target = if path.starts_with("/LAPI/") {
            path.to_owned()
        } else {
            format!("{PREFIX}{path}")
        };
        self.call_with(&self.username, &self.password, method, &target, body)
            .await
    }

    async fn get(&self, path: &str) -> Value {
        let (status, data) = self.call(Method::GET, path, None).await;
        assert_eq!(status, 200, "{path}");
        data
    }
}

fn digest(challenge: &str, username: &str, password: &str, method: &str, target: &str) -> String {
    let params = parse_digest_params(challenge.strip_prefix("Digest ").unwrap());
    let (realm, nonce) = (&params["realm"], &params["nonce"]);
    let ha1 = md5_hex(&format!("{username}:{realm}:{password}"));
    let ha2 = md5_hex(&format!("{method}:{target}"));
    let (material, suffix) = if params.contains_key("qop") {
        (
            format!("{ha1}:{nonce}:00000001:abcd:auth:{ha2}"),
            ", qop=auth, nc=00000001, cnonce=\"abcd\"",
        )
    } else {
        (format!("{ha1}:{nonce}:{ha2}"), "")
    };
    let hash = md5_hex(&material);
    format!(
        "Digest username=\"{username}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{target}\", response=\"{hash}\", algorithm=MD5{suffix}"
    )
}

fn encrypt_pin(public: &Value, password: &str) -> String {
    use base64::Engine as _;
    let e = u32::from_str_radix(public["RSAPublicKeyE"].as_str().unwrap(), 16).unwrap();
    let n = rsa::BigUint::parse_bytes(public["RSAPublicKeyN"].as_str().unwrap().as_bytes(), 16)
        .unwrap();
    let key = rsa::RsaPublicKey::new(n, e.into()).unwrap();
    let enc = EncryptingKey::new(key)
        .encrypt_with_rng(&mut rsa::rand_core::OsRng, password.as_bytes())
        .unwrap();
    base64::engine::general_purpose::STANDARD.encode(enc)
}

async fn rtsp_call(
    stream: &mut BufReader<TcpStream>,
    cseq: u8,
    method: &str,
    url: &str,
    headers: &str,
) -> String {
    stream
        .write_all(format!("{method} {url} RTSP/1.0\r\nCSeq: {cseq}\r\n{headers}\r\n").as_bytes())
        .await
        .unwrap();
    let mut response = String::new();
    loop {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        response.push_str(&line);
    }
    let n = response
        .lines()
        .find_map(|s| s.strip_prefix("Content-Length: "))
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let mut buf = vec![0; n];
    stream.read_exact(&mut buf).await.unwrap();
    response.push_str(&String::from_utf8(buf).unwrap());
    response
}

async fn receive_rtp(url: &str, username: &str, password: &str) {
    timeout(Duration::from_secs(5), async {
        let addr = url
            .strip_prefix("rtsp://")
            .unwrap()
            .split_once('/')
            .unwrap()
            .0;
        let mut stream = BufReader::new(TcpStream::connect(addr).await.unwrap());
        let res = rtsp_call(&mut stream, 1, "DESCRIBE", url, "").await;
        assert!(res.starts_with("RTSP/1.0 401"), "{res}");
        let challenge = res
            .lines()
            .find_map(|s| s.strip_prefix("WWW-Authenticate: "))
            .unwrap();
        let describe = format!(
            "Authorization: {}\r\n",
            digest(challenge, username, password, "DESCRIBE", url)
        );
        let res = rtsp_call(&mut stream, 2, "DESCRIBE", url, &describe).await;
        assert!(
            res.starts_with("RTSP/1.0 200") && res.contains("H264/90000"),
            "{res}"
        );
        let content_base = res
            .lines()
            .find_map(|s| s.strip_prefix("Content-Base: "))
            .unwrap();
        let track = format!("{content_base}trackID=0");
        let setup = format!(
            "Authorization: {}\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
            digest(challenge, username, password, "SETUP", &track)
        );
        let res = rtsp_call(&mut stream, 3, "SETUP", &track, &setup).await;
        assert!(res.starts_with("RTSP/1.0 200"), "{res}");
        let session = res
            .lines()
            .find_map(|s| s.strip_prefix("Session: "))
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let play = format!(
            "Authorization: {}\r\nSession: {session}\r\n",
            digest(challenge, username, password, "PLAY", url)
        );
        let res = rtsp_call(&mut stream, 4, "PLAY", url, &play).await;
        assert!(res.starts_with("RTSP/1.0 200"), "{res}");
        let mut header = [0; 4];
        stream.read_exact(&mut header).await.unwrap();
        assert_eq!(&header[..2], b"$\0");
        let mut rtp = vec![0; usize::from(u16::from_be_bytes([header[2], header[3]]))];
        stream.read_exact(&mut rtp).await.unwrap();
        assert!(rtp.len() > 12 && rtp[0] >> 6 == 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lapi_http_device_and_channel_online_probes() {
    let (device, client) = start(2).await;
    let info_path = "/LAPI/V1.0/System/DeviceInfo";
    assert_eq!(
        client
            .call_with("admin", "wrong-password", Method::GET, info_path, None)
            .await
            .0,
        401
    );
    let info = client.get(info_path).await;
    assert_eq!(info["DeviceName"], "Uniview test");
    assert_eq!(info["DeviceType"], 1);
    let before = lapi::now_secs();
    let time = client.get("/System/Time").await;
    let offset = chrono::Local::now().offset().local_minus_utc() / 60;
    let sign = if offset > 0 { '+' } else { '-' };
    let minutes = offset.abs();
    assert_eq!(
        time["TimeZone"],
        format!("GMT{sign}{:02}:{:02}", minutes / 60, minutes % 60)
    );
    assert_eq!(time["DateFormat"], 0);
    assert_eq!(time["HourFormat"], 1);
    assert!((before..=lapi::now_secs()).contains(&time["DeviceTime"].as_u64().unwrap()));

    for (online, status, reason) in [(true, 1, 1), (false, 0, 3), (true, 1, 1)] {
        device
            .action(TOGGLE_CHANNEL_STATUS, json!({"channel":1, "online":online}))
            .await
            .unwrap();
        let channels = client.get("/Channels/System/ChannelDetailInfos").await;
        assert_eq!(channels["Nums"], 2);
        let first = &channels["DetailInfos"][0];
        assert_eq!(first["ID"], 1);
        assert_eq!(first["Status"], status);
        assert_eq!(first["OffReason"], reason);
        assert_eq!(channels["DetailInfos"][1]["Status"], 1);
    }

    device.stop().await.unwrap();
    assert!(
        client
            .http
            .get(format!("{}{info_path}", client.base))
            .send()
            .await
            .is_err()
    );
}

#[tokio::test]
async fn lapi_preview_replay_and_http_user_management() {
    let (device, client) = start(2).await;
    let info = client.get("/System/DeviceInfo").await;
    assert_eq!(info["Manufacturer"], "UNIVIEW");
    let channels = client.get("/Channels/System/ChannelDetailInfos").await;
    assert_eq!(channels["DetailInfos"][0]["ID"], 1);
    assert_eq!(channels["DetailInfos"][1]["Status"], 1);
    for sub in [0, 1, 2] {
        let live = client.get(&format!("{STREAM}/{sub}/LiveStreamURL")).await;
        let url = live["URL"].as_str().unwrap();
        assert!(url.ends_with(&format!("/unicast/c1/s{sub}/live")));
        receive_rtp(url, "admin", "admin").await;
    }
    device
        .action(TOGGLE_CHANNEL_STATUS, json!({"channel":1,"online":false}))
        .await
        .unwrap();
    assert_eq!(
        client
            .call(Method::GET, &format!("{STREAM}/0/LiveStreamURL"), None)
            .await
            .0,
        503
    );
    let end = lapi::now_secs();
    let begin = end - 20;
    let range = format!("Begin={begin}&End={end}");
    let records = client
        .get(&format!(
            "{STREAM}/0/Records?{range}&Limit=1&RecordType=128"
        ))
        .await;
    assert_eq!(records["Nums"], 1);
    assert_eq!(records["RecordInfos"][0]["RecordType"], 128);
    let empty = client
        .get(&format!("{STREAM}/0/Records?{range}&Types=4"))
        .await;
    assert_eq!(empty["Nums"], 0);
    let day = end / 86400;
    let (year, month, _) = crate::calendar::civil_from_days(day as i64);
    let daily = client
        .get(&format!(
            "{STREAM}/0/Records/DailyDistribution?Year={year}&Month={month}"
        ))
        .await;
    let dates = daily["DailyStatus"].as_array().unwrap();
    assert_eq!(daily["Num"], dates.len());
    let replay = client.get(&format!("{STREAM}/RecordURL?{range}")).await;
    let url = replay["URL"].as_str().unwrap();
    assert!(url.contains("/c1/b") && url.ends_with("/replay/s0/"));
    receive_rtp(url, "admin", "admin").await;

    // RSA public key + HTTP user management (add / update / delete, login as new user).
    let rsa_target = "/LAPI/V1.1/System/Security/RSA";
    let rsa_res = client
        .http
        .get(format!("{}{rsa_target}", client.base))
        .send()
        .await
        .unwrap();
    assert_eq!(rsa_res.status().as_u16(), 200);
    let rsa_json: Value = serde_json::from_slice(&rsa_res.bytes().await.unwrap()).unwrap();
    let public = &rsa_json["Response"]["Data"];
    let pin = encrypt_pin(public, "operator-pass");
    let (status, _) = client
        .call(
            Method::POST,
            "/LAPI/V1.1/System/Security/User",
            Some(json!({"Level": 2, "UserName": "operator", "PIN": pin, "RSAPublicKey": public})),
        )
        .await;
    assert_eq!(status, 200);
    // New account can authenticate over HTTP with Digest.
    let (status, info) = client
        .call_with(
            "operator",
            "operator-pass",
            Method::GET,
            "/LAPI/V1.0/System/DeviceInfo",
            None,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(info["Manufacturer"], "UNIVIEW");
    let users = client.get("/LAPI/V1.1/System/Security/User").await;
    assert_eq!(users["Num"], 2);
    // Non-admin cannot add users.
    let pin2 = encrypt_pin(public, "x-pass");
    let (status, _) = client
        .call_with(
            "operator",
            "operator-pass",
            Method::POST,
            "/LAPI/V1.1/System/Security/User",
            Some(json!({"Level": 2, "UserName": "other", "PIN": pin2})),
        )
        .await;
    assert_eq!(status, 403);
    // Admin updates the operator's password.
    let new_pin = encrypt_pin(public, "operator-pass-2");
    let (status, _) = client
        .call(
            Method::PUT,
            "/LAPI/V1.1/System/Security/User",
            Some(json!({"UserName": "operator", "NewPIN": new_pin})),
        )
        .await;
    assert_eq!(status, 200);
    let (status, _) = client
        .call_with(
            "operator",
            "operator-pass-2",
            Method::GET,
            "/LAPI/V1.0/System/DeviceInfo",
            None,
        )
        .await;
    assert_eq!(status, 200);
    let (status, data) = client
        .call(
            Method::DELETE,
            "/LAPI/V1.1/System/Security/User",
            Some(json!({"Num": 1, "UserNameList": ["operator"]})),
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(data["Result"][0]["ResultCode"], 0);

    device.stop().await.unwrap();
    assert!(
        !client
            .http
            .get(&client.base)
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    );
}

#[tokio::test]
async fn lapi_subscriptions_and_all_event_notifications() {
    let (device, client) = start(2).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let app = Router::new().route(
        "/LAPI/V1.0/System/Event/Notification/{*path}",
        post(
            |State(tx): State<mpsc::UnboundedSender<(String, Value)>>, Json(body): Json<Value>| async move {
                let code = if body["Reject"] == true { -1 } else { 0 };
                tx.send(("v1.0".into(), body)).unwrap();
                Json(json!({"Response":{"ResponseCode":code,"StatusCode":code,"Data": null}}))
            },
        ),
    )
    .route(
        "/LAPI/V1.1/System/Event/Notification",
        post(
            |State(tx): State<mpsc::UnboundedSender<(String, Value)>>, body: String| async move {
                // Extract the JSON part of the multipart payload.
                let start = body.find('{').unwrap();
                let end = body.rfind('}').unwrap();
                let value: Value = serde_json::from_str(&body[start..=end]).unwrap();
                tx.send(("v1.1".into(), value)).unwrap();
                Json(json!({"Response":{"ResponseCode":0,"StatusCode":0,"Data": null}}))
            },
        ),
    )
    .with_state(tx);
    let server = Worker::spawn(move |stop| async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = stop.await;
            })
            .await
            .map_err(runtime)
    });

    let body = json!({"AddressType":0,"IPAddress":"127.0.0.1","Port":port,"Duration":30,"Type":0});
    let (status, sub) = client
        .call(Method::POST, SUBSCRIBE, Some(body.clone()))
        .await;
    assert_eq!(status, 200);
    let path = format!("{SUBSCRIBE}/{}", sub["ID"]);
    let renewed = client
        .call(
            Method::PUT,
            &path,
            Some(json!({"Duration":60,"Reference":sub["Reference"]})),
        )
        .await;
    assert_eq!(renewed.0, 200);
    assert!(renewed.1["TerminationTime"].as_u64() > sub["TerminationTime"].as_u64());
    let mut foreign = body;
    foreign["IPAddress"] = json!("203.0.113.253");
    assert_eq!(
        client.call(Method::POST, SUBSCRIBE, Some(foreign)).await.0,
        403
    );

    // Every 6.4 event type builds and delivers to the subscriber.
    for def in catalog::EVENTS {
        let result = device
            .action(TRIGGER_EVENT, json!({"event_type": def.key, "channel": 1}))
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", def.key));
        assert_eq!(result["delivered"], 1, "{}", def.key);
        let (kind, message) = rx.try_recv().unwrap();
        assert_eq!(kind, if def.v11 { "v1.1" } else { "v1.0" });
        assert_eq!(result["notification"], catalog::notification_path(def));
        if def.v11 {
            assert!(message["EventInfo"]["Reference"].as_str().is_some());
        } else {
            assert_eq!(message["Reference"], sub["Reference"]);
        }
    }

    // Field overrides and image upload for a behavior event.
    let delivered = device
        .action(
            TRIGGER_EVENT,
            json!({
                "event_type": "hat_detection",
                "channel": 2,
                "fields": {"alarm_type": "ChefHatAlarm", "source_name": "Kitchen", "target_position": "10,10;20,20"},
                "image_base64": "/9j/4AAQSkZJRgABAQAAAQABAAD/wAARCAABAAEDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAX/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oADAMBAAIQAxAAAAF//8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABBQJ//8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAgBAwEBPwF//8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAgBAgEBPwF//8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQAGPwJ//8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPyF//9oADAMBAAIAAwAAABD/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAEDAQE/EB//xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAECAQE/EB//xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oACAEBAAE/EB//2Q=="
            }),
        )
        .await
        .unwrap();
    assert_eq!(delivered["delivered"], 1);
    let (_, message) = rx.try_recv().unwrap();
    assert_eq!(message["AlarmType"], "ChefHatAlarm");
    assert_eq!(message["SourceName"], "Kitchen");
    assert_eq!(message["AlarmPicture"]["ImageNum"], 1);
    assert!(
        message["AlarmPicture"]["ImageList"][0]["Size"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(
        message["TargetsInfo"]["TargetsInfoList"][0]["Position"],
        "10,10;20,20"
    );

    // People count and heatmap shapes.
    let delivered = device
        .action(
            TRIGGER_EVENT,
            json!({"event_type": "people_count_area", "channel": 1}),
        )
        .await
        .unwrap();
    assert_eq!(delivered["delivered"], 1);
    let (_, message) = rx.try_recv().unwrap();
    assert_eq!(message["AreaNum"], 1);
    assert_eq!(message["AreaRuleDataList"][0]["ObjectNum"], 20);
    let delivered = device
        .action(TRIGGER_EVENT, json!({"event_type": "heatmap", "channel": 1, "fields": {"width": 4, "height": 4, "heat_value": 7}}))
        .await
        .unwrap();
    assert_eq!(delivered["delivered"], 1);
    let (_, message) = rx.try_recv().unwrap();
    assert_eq!(message["HeatDataLen"], 16);
    assert_eq!(message["HeatData"], "BwcHBwcHBwcHBwcHBwcHBw==");

    // Subscription type filtering.
    let _ = client.call(Method::DELETE, &path, None).await;
    let (_, sub2) = client
        .call(
            Method::POST,
            SUBSCRIBE,
            Some(
                json!({"AddressType":0,"IPAddress":"127.0.0.1","Port":port,"Duration":30,"Type":4}),
            ),
        )
        .await;
    let none = device
        .action(TRIGGER_EVENT, json!({"event_type": "hat_detection"}))
        .await
        .unwrap();
    assert_eq!(none["attempted"], 0);
    let _ = client
        .call(Method::DELETE, &format!("{SUBSCRIBE}/{}", sub2["ID"]), None)
        .await;
    assert!(
        device
            .action(TRIGGER_EVENT, json!({"event_type": "not_a_real_event"}))
            .await
            .is_err()
    );
    device.stop().await.unwrap();
    server.stop().await.unwrap();
}

async fn rtsp_describe_status(url: &str, username: &str, password: &str) -> String {
    let addr = url
        .strip_prefix("rtsp://")
        .unwrap()
        .split_once('/')
        .unwrap()
        .0;
    let mut stream = BufReader::new(TcpStream::connect(addr).await.unwrap());
    let res = rtsp_call(&mut stream, 1, "DESCRIBE", url, "").await;
    let challenge = res
        .lines()
        .find_map(|s| s.strip_prefix("WWW-Authenticate: "))
        .unwrap();
    let auth = format!(
        "Authorization: {}\r\n",
        digest(challenge, username, password, "DESCRIBE", url)
    );
    rtsp_call(&mut stream, 2, "DESCRIBE", url, &auth).await
}

#[tokio::test]
async fn lapi_user_changes_sync_with_rtsp_and_hardening_checks() {
    // Config::parse must write back trimmed username.
    let parsed_cfg =
        Config::parse(&json!({"username": "  admin  ", "password": "secret"})).unwrap();
    assert_eq!(parsed_cfg.username, "admin");

    let (device, client) = start(1).await;
    let live_url = client.get(&format!("{STREAM}/0/LiveStreamURL")).await["URL"]
        .as_str()
        .unwrap()
        .to_owned();

    // Fetch RSA public key.
    let rsa_res = client
        .http
        .get(format!("{}/LAPI/V1.1/System/Security/RSA", client.base))
        .send()
        .await
        .unwrap();
    let rsa_json: Value = serde_json::from_slice(&rsa_res.bytes().await.unwrap()).unwrap();
    let public = &rsa_json["Response"]["Data"];

    // Add operator user -> immediately works for RTSP Digest.
    let pin = encrypt_pin(public, "op-pass-1");
    let (status, _) = client
        .call(
            Method::POST,
            "/LAPI/V1.1/System/Security/User",
            Some(json!({"Level": 2, "UserName": "operator", "PIN": pin})),
        )
        .await;
    assert_eq!(status, 200);
    receive_rtp(&live_url, "operator", "op-pass-1").await;

    // Privilege escalation to Level 0 or reserved Level 3 must be rejected with 400.
    for forbidden_level in [0, 3] {
        let (status, _) = client
            .call(
                Method::PUT,
                "/LAPI/V1.1/System/Security/User",
                Some(json!({"UserName": "operator", "Level": forbidden_level})),
            )
            .await;
        assert_eq!(status, 400, "level={forbidden_level}");
    }
    // Level 1 is allowed.
    let (status, _) = client
        .call(
            Method::PUT,
            "/LAPI/V1.1/System/Security/User",
            Some(json!({"UserName": "operator", "Level": 1})),
        )
        .await;
    assert_eq!(status, 200);

    // Update operator password -> old password immediately fails on RTSP, new password succeeds.
    let new_pin = encrypt_pin(public, "op-pass-2");
    let (status, _) = client
        .call(
            Method::PUT,
            "/LAPI/V1.1/System/Security/User",
            Some(json!({"UserName": "operator", "NewPIN": new_pin})),
        )
        .await;
    assert_eq!(status, 200);
    let old_res = rtsp_describe_status(&live_url, "operator", "op-pass-1").await;
    assert!(old_res.starts_with("RTSP/1.0 401"), "{old_res}");
    receive_rtp(&live_url, "operator", "op-pass-2").await;

    // Delete operator -> immediately rejected on RTSP.
    let (status, _) = client
        .call(
            Method::DELETE,
            "/LAPI/V1.1/System/Security/User",
            Some(json!({"Num": 1, "UserNameList": ["operator"]})),
        )
        .await;
    assert_eq!(status, 200);
    let del_res = rtsp_describe_status(&live_url, "operator", "op-pass-2").await;
    assert!(del_res.starts_with("RTSP/1.0 401"), "{del_res}");

    // Digest auth accepts lowercase algorithm=md5 and quoted URI containing comma.
    let comma_target = "/LAPI/V1.0/System/DeviceInfo?tag=a,b";
    let challenge_resp = client
        .http
        .get(format!("{}{comma_target}", client.base))
        .send()
        .await
        .unwrap();
    assert_eq!(challenge_resp.status().as_u16(), 401);
    let challenge = challenge_resp.headers()["www-authenticate"]
        .to_str()
        .unwrap()
        .to_owned();
    let lower_auth = digest(&challenge, "admin", "admin", "GET", comma_target)
        .replace("algorithm=MD5", "algorithm=md5");
    let ok_resp = client
        .http
        .get(format!("{}{comma_target}", client.base))
        .header("Authorization", lower_auth)
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status().as_u16(), 200);

    device.stop().await.unwrap();
}

#[tokio::test]
async fn lapi_event_catalog_and_payload_consistency() {
    // alarm must advertise supports_image = false in both catalog and schema.
    let cat = uniview_event_catalog();
    let alarm_entry = cat["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["key"] == "alarm")
        .unwrap();
    assert_eq!(alarm_entry["supports_image"], false);
    assert_eq!(
        uniview_event_schema("alarm").unwrap()["supports_image"],
        false
    );
    assert_eq!(
        uniview_event_schema("hat_detection").unwrap()["supports_image"],
        true
    );

    let (device, _client) = start(1).await;
    let tiny_jpeg_b64 = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q==";

    // falling_objects must include TargetsInfo.
    let fo = device
        .action(
            TRIGGER_EVENT,
            json!({
                "event_type": "falling_objects",
                "fields": {"target_position": "100,200;300,400"}
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        fo["payload"]["TargetsInfo"]["TargetsInfoList"][0]["Position"],
        "100,200;300,400"
    );

    // structure: default attaches 5 real photos (panorama + face/person/vehicle/plate crops);
    // explicit include_image=false sets all *AttachIndex == 0; explicit image_base64 keeps single-image index 1.
    let st_default = device
        .action(TRIGGER_EVENT, json!({"event_type": "structure"}))
        .await
        .unwrap();
    assert_eq!(st_default["payload"]["StructureInfo"]["ImageNum"], 5);
    assert_eq!(
        st_default["payload"]["StructureInfo"]["ObjInfo"]["FaceInfoList"][0]["LargePicAttachIndex"],
        1
    );
    assert_eq!(
        st_default["payload"]["StructureInfo"]["ObjInfo"]["FaceInfoList"][0]["SmallPicAttachIndex"],
        2
    );
    assert_eq!(
        st_default["payload"]["StructureInfo"]["ObjInfo"]["PersonInfoList"][0]["SmallPicAttachIndex"],
        3
    );
    assert_eq!(
        st_default["payload"]["StructureInfo"]["ObjInfo"]["VehicleInfoList"][0]["SmallPicAttachIndex"],
        4
    );
    assert_eq!(
        st_default["payload"]["StructureInfo"]["ObjInfo"]["VehicleInfoList"][0]["PlateAttributeInfo"]
            ["PlatePicAttachIndex"],
        5
    );
    for img in st_default["payload"]["StructureInfo"]["ImageInfoList"]
        .as_array()
        .unwrap()
    {
        let raw = crate::itc_events::base64_decode(img["Data"].as_str().unwrap()).unwrap();
        assert_eq!(img["Size"].as_u64().unwrap() as usize, raw.len());
        let (w, h) = crate::event_images::jpeg_dimensions(&raw).unwrap();
        assert_eq!(img["Width"].as_u64().unwrap(), u64::from(w));
        assert_eq!(img["Height"].as_u64().unwrap(), u64::from(h));
    }

    let st_no_img = device
        .action(
            TRIGGER_EVENT,
            json!({"event_type": "structure", "include_image": false}),
        )
        .await
        .unwrap();
    assert_eq!(st_no_img["payload"]["StructureInfo"]["ImageNum"], 0);
    assert_eq!(
        st_no_img["payload"]["StructureInfo"]["ObjInfo"]["FaceInfoList"][0]["SmallPicAttachIndex"],
        0
    );
    assert_eq!(
        st_no_img["payload"]["StructureInfo"]["ObjInfo"]["VehicleInfoList"][0]["PlateAttributeInfo"]
            ["PlatePicAttachIndex"],
        0
    );

    let st_img = device
        .action(
            TRIGGER_EVENT,
            json!({"event_type": "structure", "image_base64": tiny_jpeg_b64}),
        )
        .await
        .unwrap();
    assert_eq!(st_img["payload"]["StructureInfo"]["ImageNum"], 1);
    assert_eq!(
        st_img["payload"]["StructureInfo"]["ObjInfo"]["FaceInfoList"][0]["SmallPicAttachIndex"],
        1
    );
    assert_eq!(
        st_img["payload"]["StructureInfo"]["ObjInfo"]["PersonInfoList"][0]["LargePicAttachIndex"],
        1
    );
    assert_eq!(
        st_img["payload"]["StructureInfo"]["ObjInfo"]["VehicleInfoList"][0]["PlateAttributeInfo"]["PlatePicAttachIndex"],
        1
    );

    // person_info: default attaches distinct real panorama (BigImage) and cropped face (SmallImage).
    let pi_default = device
        .action(TRIGGER_EVENT, json!({"event_type": "person_info"}))
        .await
        .unwrap();
    let pi_snap = &pi_default["payload"]["PersonEventInfo"]["FaceInfoList"][0]["CompareInfo"]["SnapshotImage"];
    let big_b64 = pi_snap["BigImage"]["Data"].as_str().unwrap();
    let small_b64 = pi_snap["SmallImage"]["Data"].as_str().unwrap();
    assert!(!big_b64.is_empty() && !small_b64.is_empty());
    assert_ne!(big_b64, small_b64);
    assert!(
        crate::event_images::jpeg_dimensions(&crate::itc_events::base64_decode(big_b64).unwrap())
            .is_some()
    );
    assert!(
        crate::event_images::jpeg_dimensions(&crate::itc_events::base64_decode(small_b64).unwrap())
            .is_some()
    );
    let snap1 = device.snapshot().await.details;
    assert_eq!(snap1["recent_events"][0]["event_type"], "person_info");
    assert_eq!(snap1["recent_events"][0]["has_image"], true);

    let _ = device
        .action(
            TRIGGER_EVENT,
            json!({"event_type": "person_info", "image_base64": tiny_jpeg_b64}),
        )
        .await
        .unwrap();
    let snap2 = device.snapshot().await.details;
    assert_eq!(snap2["recent_events"][0]["event_type"], "person_info");
    assert_eq!(snap2["recent_events"][0]["has_image"], true);

    // include_image: false omits built-in images and ignores provided base64.
    let _ = device
        .action(
            TRIGGER_EVENT,
            json!({"event_type": "person_info", "image_base64": tiny_jpeg_b64, "include_image": false}),
        )
        .await
        .unwrap();
    let snap3 = device.snapshot().await.details;
    assert_eq!(snap3["recent_events"][0]["has_image"], false);
    assert_eq!(snap3["recent_events"][0]["source"], "manual");

    // reflective_clothes (V1.1) and conflagration default to real photos; oversized image is rejected.
    let rc = device
        .action(TRIGGER_EVENT, json!({"event_type": "reflective_clothes"}))
        .await
        .unwrap();
    assert_eq!(rc["payload"]["ImageNum"], 1);
    let rc_raw =
        crate::itc_events::base64_decode(rc["payload"]["ImageList"][0]["Data"].as_str().unwrap())
            .unwrap();
    assert!(crate::event_images::jpeg_dimensions(&rc_raw).is_some());

    let too_big = crate::itc_events::base64_encode(&vec![0u8; 3 * 1024 * 1024 + 1]);
    assert!(
        device
            .action(
                TRIGGER_EVENT,
                json!({"event_type": "conflagration", "image_base64": too_big})
            )
            .await
            .is_err()
    );

    // Burst fire records source="burst" and returns burst_count.
    let burst = device
        .action(
            TRIGGER_EVENT,
            json!({"event_type": "alarm", "count": 3, "interval_ms": 0}),
        )
        .await
        .unwrap();
    assert_eq!(burst["burst_count"], 3);
    assert_eq!(burst["source"], "burst");
    assert_eq!(
        device.snapshot().await.details["recent_events"][0]["source"],
        "burst"
    );

    // Clear history removes recent events.
    let cleared = device.action(CLEAR_EVENT_HISTORY, json!({})).await.unwrap();
    assert_eq!(cleared["cleared"], true);
    assert_eq!(
        device.snapshot().await.details["recent_events"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // Catalog advertises scenarios for the auto-event scheduler.
    let scenarios = cat["scenarios"].as_array().unwrap();
    assert!(scenarios.iter().any(|s| s["id"] == "security"));
    assert!(scenarios.iter().any(|s| s["id"] == "all"));

    // Auto events respect include_image=true by default and include_image=false when disabled.
    let auto_st = device
        .action(
            START_AUTO_EVENTS,
            json!({"events": ["conflagration"], "interval_ms": 500, "max_count": 1}),
        )
        .await
        .unwrap();
    assert_eq!(auto_st["enabled"], true);
    assert_eq!(auto_st["include_image"], true);
    tokio::time::sleep(Duration::from_millis(650)).await;
    let stop_st = device.action(STOP_AUTO_EVENTS, json!({})).await.unwrap();
    assert_eq!(stop_st["enabled"], false);
    assert!(stop_st["sent_count"].as_u64().unwrap() >= 1);
    let snap4 = device.snapshot().await.details;
    assert_eq!(snap4["auto_event"]["enabled"], false);
    assert_eq!(snap4["recent_events"][0]["source"], "auto");
    assert_eq!(snap4["recent_events"][0]["has_image"], true);

    let auto_no_img = device
        .action(
            START_AUTO_EVENTS,
            json!({"events": ["conflagration"], "interval_ms": 500, "include_image": false, "max_count": 1}),
        )
        .await
        .unwrap();
    assert_eq!(auto_no_img["include_image"], false);
    tokio::time::sleep(Duration::from_millis(650)).await;
    let _ = device.action(STOP_AUTO_EVENTS, json!({})).await.unwrap();
    let snap5 = device.snapshot().await.details;
    assert_eq!(snap5["recent_events"][0]["source"], "auto");
    assert_eq!(snap5["recent_events"][0]["has_image"], false);

    device.stop().await.unwrap();
}
