use std::time::Duration;

use axum::{Json, Router, extract::State, http::Method, routing::post};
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
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap(),
        base: instance.snapshot().await.details["api_url"]
            .as_str()
            .unwrap()
            .to_owned(),
        auth: credentials().unwrap(),
    };
    (instance, client)
}

struct Client {
    http: reqwest::Client,
    base: String,
    auth: RtspAuth,
}

impl Client {
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let target = format!("{PREFIX}{path}");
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
        let authorization = digest(&challenge, &self.auth, method.as_str(), &target);
        let mut req = self
            .http
            .request(method, url)
            .header("Authorization", authorization);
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

    async fn get(&self, path: &str) -> Value {
        let (status, data) = self.call(Method::GET, path, None).await;
        assert_eq!(status, 200, "{path}");
        data
    }
}

fn digest(challenge: &str, auth: &RtspAuth, method: &str, target: &str) -> String {
    let params = parse_digest_params(challenge.strip_prefix("Digest ").unwrap());
    let (realm, nonce) = (&params["realm"], &params["nonce"]);
    let ha1 = md5_hex(&format!("{}:{realm}:{}", auth.username, auth.password));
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
        "Digest username=\"{}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{target}\", response=\"{hash}\", algorithm=MD5{suffix}",
        auth.username
    )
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

async fn receive_rtp(url: &str, auth: &RtspAuth) {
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
            digest(challenge, auth, "DESCRIBE", url)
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
            digest(challenge, auth, "SETUP", &track)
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
            digest(challenge, auth, "PLAY", url)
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
async fn lapi_preview_and_replay_return_playable_uniview_urls() {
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
        receive_rtp(url, &client.auth).await;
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
    receive_rtp(url, &client.auth).await;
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
async fn lapi_subscriptions_filter_renew_and_report_callback_ack() {
    let (device, client) = start(2).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let app = Router::new().route("/LAPI/V1.0/System/Event/Notification/{*path}", post(
        |State(tx): State<mpsc::UnboundedSender<Value>>, Json(body): Json<Value>| async move {
            let code = if body["Reject"] == true { -1 } else { 0 };
            tx.send(body).unwrap();
            Json(json!({"Response":{"ResponseCode":code,"StatusCode":code,"Data": null}}))
        },
    )).with_state(tx);
    let server = Worker::spawn(move |stop| async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = stop.await;
            })
            .await
            .map_err(runtime)
    });
    let body = json!({"AddressType":0,"IPAddress":"127.0.0.1","Port":port,"Duration":30,"Type":2,"ImagePushMode":1});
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
    let none = device
        .action(
            TRIGGER_EVENT,
            json!({"event_type":"DifferentType", "category_bit":7}),
        )
        .await
        .unwrap();
    assert_eq!(none["attempted"], 0);
    let delivered = device.action(TRIGGER_EVENT, json!({"event_type":"VendorType", "channel":2, "payload":{"AlarmInfo":{"RelatedID":"zone-5"},"Extra":[7]}})).await.unwrap();
    assert_eq!(delivered["delivered"], 1);
    let message = rx.try_recv().unwrap();
    assert_eq!(message["Reference"], sub["Reference"]);
    assert_eq!(message["AlarmInfo"]["AlarmType"], "VendorType");
    assert_eq!(message["AlarmInfo"]["AlarmSrcID"], 2);
    assert_eq!(message["AlarmInfo"]["RelatedID"], "zone-5");
    assert_eq!(message["Extra"], json!([7]));
    let rejected = device.action(TRIGGER_EVENT, json!({"event_type":"LineCount","notification":"PeopleCount/LineRuleData","payload":{"Reject":true}})).await.unwrap();
    assert_eq!(rejected["failed"], 1);
    assert_eq!(rx.try_recv().unwrap()["Reject"], true);
    assert_eq!(client.call(Method::DELETE, &path, None).await.0, 200);
    assert_eq!(
        device
            .action(TRIGGER_EVENT, json!({"event_type":"Cancelled"}))
            .await
            .unwrap()["attempted"],
        0
    );
    assert!(
        device
            .action(
                TRIGGER_EVENT,
                json!({"event_type":"Invalid", "notification":"../other"})
            )
            .await
            .is_err()
    );
    device.stop().await.unwrap();
    server.stop().await.unwrap();
}
