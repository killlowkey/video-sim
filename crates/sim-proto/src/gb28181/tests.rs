use super::*;
use gb28181_rs::ps::parse_ps_to_nal_units;
use gb28181_rs::sip::parse_digest_auth;
use md5::{Digest, Md5};
use sim_media::{builtin_clip, sample};

const PLATFORM: &str = "34020000002000000099";
const DEVICE: &str = "34020000001320000099";
const REALM: &str = "3402000000";
const PASSWORD: &str = "loopback-test-password";
const NONCE: &str = "videosim-loopback-nonce";

fn operator(addr: &str) -> Result<Operator, DriverError> {
    Operator::parse(
        Some(addr.into()),
        Some(PLATFORM.into()),
        None,
        Some(PASSWORD.into()),
        Some("udp".into()),
    )
}

#[test]
fn requires_literal_ipv4_operator_upstream() {
    for value in [
        "localhost:5060",
        "[::1]:5060",
        "0.0.0.0:5060",
        "239.0.0.1:5060",
        "255.255.255.255:5060",
        "127.0.0.1:0",
        "http://127.0.0.1:5060",
    ] {
        assert!(operator(value).is_err(), "accepted {value}");
    }
    assert_eq!(operator("127.0.0.1:5060").unwrap().domain, REALM);
    assert!(Operator::parse(None, None, None, None, None).is_err());
}

#[test]
fn multi_channel_and_override_resolution() {
    let ids = build_channel_ids(DEVICE, 3);
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], DEVICE);
    assert_eq!(ids[1], "34020000001320000100");
    assert_eq!(ids[2], "34020000001320000101");

    let global = GbSettings {
        upstream_host: "127.0.0.1".into(),
        upstream_port: 5060,
        upstream: "127.0.0.1:5060".into(),
        platform_id: PLATFORM.into(),
        domain: REALM.into(),
        password: "global-pass".into(),
        transport: "udp".into(),
        media_port_min: 0,
        media_port_max: 0,
    };
    let cfg = Config {
        device_id: DEVICE.into(),
        channels: 4,
        transport: Some("tcp".into()),
        local_port: 0,
        upstream_host: Some("127.0.0.1".into()),
        upstream_port: Some(5061),
        upstream: None,
        platform_id: None,
        domain: None,
        password: Some("dev-pass".into()),
        media_file: None,
        fps: None,
        bitrate_kbps: None,
        audio_mode: None,
        media_port_min: None,
        media_port_max: None,
        channel_media: Vec::new(),
        fault: None,
    };
    let resolved = Operator::resolve(&cfg, &global).unwrap();
    assert_eq!(resolved.upstream.port(), 5061);
    assert_eq!(resolved.platform_id, PLATFORM);
    assert_eq!(resolved.password.as_deref(), Some("dev-pass"));
    assert_eq!(resolved.transport, SipTransport::Tcp);

    // Default server SIP ID & port when only upstream_host is set.
    let empty_global = GbSettings::default();
    let minimal = Config {
        device_id: DEVICE.into(),
        channels: 1,
        transport: None,
        local_port: 0,
        upstream_host: Some("127.0.0.1".into()),
        upstream_port: None,
        upstream: None,
        platform_id: None,
        domain: None,
        password: None,
        media_file: None,
        fps: None,
        bitrate_kbps: None,
        audio_mode: None,
        media_port_min: None,
        media_port_max: None,
        channel_media: Vec::new(),
        fault: None,
    };
    let default_resolved = Operator::resolve(&minimal, &empty_global).unwrap();
    assert_eq!(default_resolved.upstream.to_string(), "127.0.0.1:5060");
    assert_eq!(default_resolved.platform_id, DEFAULT_GB_PLATFORM_ID);
    assert_eq!(default_resolved.domain, "3402000000");
}

#[test]
fn parse_ptz_cmd_presets_and_validation() {
    assert_eq!(
        parse_ptz_cmd("A50F018100010037"),
        Some(PtzCommand::SetPreset(1))
    );
    assert_eq!(
        parse_ptz_cmd("a5 0f 01 82 00 ff 00 36"),
        Some(PtzCommand::CallPreset(255))
    );
    assert_eq!(
        parse_ptz_cmd("A50F0183000A0042"),
        Some(PtzCommand::DeletePreset(10))
    );
    // Directional PTZ move & stop accepted as Other
    assert_eq!(parse_ptz_cmd("A50F01011F0000D5"), Some(PtzCommand::Other));
    assert_eq!(parse_ptz_cmd("A50F0100000000B5"), Some(PtzCommand::Other));
    // Preset 0, wrong prefix, or bad length rejected
    assert_eq!(parse_ptz_cmd("A50F018100000036"), None);
    assert_eq!(parse_ptz_cmd("A50F018200000037"), None);
    assert_eq!(parse_ptz_cmd("A50F018300000038"), None);
    assert_eq!(parse_ptz_cmd("B50F018100010047"), None);
    assert_eq!(parse_ptz_cmd("A50F0181"), None);
}

fn request(method: &str, call: &str, cseq: u32, to_tag: Option<&str>, body: &str) -> String {
    request_to(DEVICE, method, call, cseq, to_tag, body)
}

fn request_to(
    device: &str,
    method: &str,
    call: &str,
    cseq: u32,
    to_tag: Option<&str>,
    body: &str,
) -> String {
    let tag = to_tag.map(|t| format!(";tag={t}")).unwrap_or_default();
    let content_type = match method {
        "INVITE" => "Content-Type: application/sdp\r\n",
        "MESSAGE" => "Content-Type: Application/MANSCDP+xml\r\n",
        "INFO" => "Content-Type: Application/MANSRTSP\r\n",
        _ => "",
    };
    format!(
        "{method} sip:{device}@{REALM} SIP/2.0\r\nVia: SIP/2.0/UDP 127.0.0.1;branch=z9hG4bK{call}{cseq};rport\r\nFrom: <sip:{PLATFORM}@{REALM}>;tag=loopback\r\nTo: <sip:{device}@{REALM}>{tag}\r\nCall-ID: {call}\r\nCSeq: {cseq} {method}\r\n{content_type}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn sdp(ip: &str, port: u16) -> String {
    format!(
        "v=0\r\no={PLATFORM} 0 0 IN IP4 {ip}\r\ns=Play\r\nc=IN IP4 {ip}\r\nt=0 0\r\nm=video {port} RTP/AVP 96\r\na=recvonly\r\na=rtpmap:96 PS/90000\r\ny=0000000777\r\n"
    )
}

fn playback_sdp(ip: &str, port: u16, start_secs: u64, end_secs: u64, ssrc: u32) -> String {
    format!(
        "v=0\r\no={PLATFORM} 0 0 IN IP4 {ip}\r\ns=Playback\r\nc=IN IP4 {ip}\r\nt={start_secs} {end_secs}\r\nm=video {port} RTP/AVP 96\r\na=recvonly\r\na=rtpmap:96 PS/90000\r\ny={ssrc:010}\r\n"
    )
}

async fn recv(
    platform: &UdpSocket,
    filter: impl Fn(&SipMessage) -> bool,
) -> (SipMessage, std::net::SocketAddr) {
    timeout(Duration::from_secs(2), async {
        let mut buf = [0; MAX_SIP];
        loop {
            let (len, peer) = platform.recv_from(&mut buf).await.unwrap();
            let message = parse_sip(&buf[..len]).unwrap();
            if filter(&message) {
                return (message, peer);
            }
        }
    })
    .await
    .expect("SIP reply timed out")
}

async fn send(sock: &UdpSocket, peer: std::net::SocketAddr, text: &str) {
    sock.send_to(text.as_bytes(), peer).await.unwrap();
}

fn ok(request: &SipMessage) -> bool {
    request.status_code == Some(SipStatusCode::Ok)
}

fn md5(value: &str) -> String {
    format!("{:x}", Md5::digest(value.as_bytes()))
}

#[tokio::test]
async fn loopback_platform_can_register_query_and_play_embedded_ps_rtp() {
    let platform = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let media = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = media.local_addr().unwrap().port();
    let instance = start(
        Config {
            device_id: DEVICE.into(),
            channels: 1,
            transport: Some("udp".into()),
            local_port: 0,
            upstream_host: None,
            upstream_port: None,
            upstream: None,
            platform_id: None,
            domain: None,
            password: None,
            media_file: None,
            fps: None,
            bitrate_kbps: None,
            audio_mode: None,
            media_port_min: None,
            media_port_max: None,
            channel_media: Vec::new(),
            fault: None,
        },
        "相机&<test>".into(),
        operator(&platform.local_addr().unwrap().to_string()).unwrap(),
        StreamProfile::new(builtin_clip(), None, None),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();
    let (initial, peer) = recv(&platform, |m| m.method == Some(SipMethod::Register)).await;
    assert_eq!(
        initial.uri.as_deref(),
        Some(format!("sip:{PLATFORM}@{REALM}").as_str())
    );
    assert!(
        initial
            .get_header("Contact")
            .unwrap()
            .contains(&peer.to_string())
    );
    assert!(initial.get_header("Authorization").is_none());
    let mut challenge = reply(&initial, "401 Unauthorized");
    challenge.headers.push(("WWW-Authenticate".into(), format!("Digest realm=\"{REALM}\", nonce=\"{NONCE}\", algorithm=MD5, qop=\"auth\", opaque=\"test\"")));
    send(&platform, peer, &challenge.serialize()).await;
    let (authenticated, _) = recv(&platform, |m| {
        m.method == Some(SipMethod::Register) && m.get_header("Authorization").is_some()
    })
    .await;
    let auth_text = authenticated.get_header("Authorization").unwrap();
    let authorization = parse_digest_auth(auth_text).unwrap();
    let cnonce = auth_text
        .split(',')
        .find_map(|s| s.trim().strip_prefix("cnonce=\""))
        .unwrap()
        .trim_end_matches('"');
    assert_eq!(authorization.username, DEVICE);
    assert_eq!(authorization.uri, authenticated.uri.clone().unwrap());
    assert_eq!(authorization.opaque.as_deref(), Some("test"));
    let ha1 = md5(&format!("{DEVICE}:{REALM}:{PASSWORD}"));
    let ha2 = md5(&format!("REGISTER:{}", authorization.uri));
    assert_eq!(
        authorization.response,
        md5(&format!("{ha1}:{NONCE}:00000001:{cnonce}:auth:{ha2}"))
    );
    // A stale 200 to the unauthenticated transaction must not register the device.
    send(&platform, peer, &reply(&initial, "200 OK").serialize()).await;
    let mut packet = [0; 1500];
    assert!(
        timeout(Duration::from_millis(150), platform.recv_from(&mut packet))
            .await
            .is_err()
    );
    assert!(
        !instance.snapshot().await.details["registered"]
            .as_bool()
            .unwrap()
    );
    send(
        &platform,
        peer,
        &reply(&authenticated, "200 OK").serialize(),
    )
    .await;
    let (keepalive, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>Keepalive</CmdType>")
    })
    .await;
    send(&platform, peer, &reply(&keepalive, "200 OK").serialize()).await;
    assert_eq!(
        instance.snapshot().await.details["registration"],
        "registered"
    );

    let query = format!(
        "<Query><CmdType>Catalog</CmdType><SN>15</SN><DeviceID>{DEVICE}</DeviceID></Query>"
    );
    send(
        &platform,
        peer,
        &request("MESSAGE", "catalog", 1, None, &query),
    )
    .await;
    let (ack, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("catalog")).await;
    assert!(ok(&ack));
    let (catalog, _) = recv(&platform, |m| m.body.contains("<CmdType>Catalog</CmdType>")).await;
    assert!(catalog.body.contains("<SN>15</SN>"));
    assert!(catalog.body.contains(&format!(
        "<DeviceList Num=\"1\"><Item><DeviceID>{DEVICE}</DeviceID>"
    )));
    assert!(catalog.body.contains("<Name>相机&amp;&lt;test&gt;</Name>"));
    assert!(catalog.body.contains("<IPAddress>127.0.0.1</IPAddress>"));
    assert!(
        catalog
            .body
            .contains(&format!("<Port>{}</Port>", peer.port()))
    );
    assert!(catalog.body.contains("<Info><PTZType>1</PTZType></Info>"));
    send(&platform, peer, &reply(&catalog, "200 OK").serialize()).await;

    // PresetQuery returns default presets
    let preset_query = format!(
        "<Query><CmdType>PresetQuery</CmdType><SN>21</SN><DeviceID>{DEVICE}</DeviceID></Query>"
    );
    send(
        &platform,
        peer,
        &request("MESSAGE", "preset-q1", 1, None, &preset_query),
    )
    .await;
    let (pq_ack, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("preset-q1")).await;
    assert!(ok(&pq_ack));
    let (pq_resp, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>PresetQuery</CmdType>") && m.body.contains("<SN>21</SN>")
    })
    .await;
    assert!(pq_resp.body.contains("<PresetList Num=\"2\">"));
    assert!(
        pq_resp
            .body
            .contains("<PresetID>1</PresetID><PresetName>Preset_1</PresetName>")
    );
    assert!(
        pq_resp
            .body
            .contains("<PresetID>2</PresetID><PresetName>Preset_2</PresetName>")
    );
    send(&platform, peer, &reply(&pq_resp, "200 OK").serialize()).await;

    // DeviceControl SetPreset (0x81) preset 5 with custom name
    let set_preset_xml = format!(
        "<Control><CmdType>DeviceControl</CmdType><SN>22</SN><DeviceID>{DEVICE}</DeviceID><PTZCmd>A50F01810005003B</PTZCmd><Info><ControlPriority>5</ControlPriority><PresetName>MainGate</PresetName></Info></Control>"
    );
    send(
        &platform,
        peer,
        &request("MESSAGE", "preset-set", 1, None, &set_preset_xml),
    )
    .await;
    let (set_ack, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("preset-set")).await;
    assert!(ok(&set_ack));
    let (set_resp, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>DeviceControl</CmdType>") && m.body.contains("<SN>22</SN>")
    })
    .await;
    assert!(set_resp.body.contains("<Result>OK</Result>"));
    send(&platform, peer, &reply(&set_resp, "200 OK").serialize()).await;

    // DeviceControl CallPreset (0x82) preset 2
    let call_preset_xml = format!(
        "<Control><CmdType>DeviceControl</CmdType><SN>23</SN><DeviceID>{DEVICE}</DeviceID><PTZCmd>A50F018200020039</PTZCmd></Control>"
    );
    send(
        &platform,
        peer,
        &request("MESSAGE", "preset-call", 1, None, &call_preset_xml),
    )
    .await;
    let (call_ack, _) = recv(&platform, |m| {
        m.get_header("Call-ID") == Some("preset-call")
    })
    .await;
    assert!(ok(&call_ack));
    let (call_resp, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>DeviceControl</CmdType>") && m.body.contains("<SN>23</SN>")
    })
    .await;
    assert!(call_resp.body.contains("<Result>OK</Result>"));
    send(&platform, peer, &reply(&call_resp, "200 OK").serialize()).await;
    assert_eq!(
        instance.snapshot().await.details["presets"][0]["active_preset"],
        2
    );

    // DeviceControl DeletePreset (0x83) preset 2
    let del_preset_xml = format!(
        "<Control><CmdType>DeviceControl</CmdType><SN>24</SN><DeviceID>{DEVICE}</DeviceID><PTZCmd>A50F01830002003A</PTZCmd></Control>"
    );
    send(
        &platform,
        peer,
        &request("MESSAGE", "preset-del", 1, None, &del_preset_xml),
    )
    .await;
    let (del_ack, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("preset-del")).await;
    assert!(ok(&del_ack));
    let (del_resp, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>DeviceControl</CmdType>") && m.body.contains("<SN>24</SN>")
    })
    .await;
    assert!(del_resp.body.contains("<Result>OK</Result>"));
    send(&platform, peer, &reply(&del_resp, "200 OK").serialize()).await;

    // Local actions also sync with PresetQuery
    instance
        .action("set_preset", json!({ "preset_id": 8, "name": "Lobby" }))
        .await
        .unwrap();
    instance
        .action("goto_preset", json!({ "preset_id": 8 }))
        .await
        .unwrap();
    assert_eq!(
        instance.snapshot().await.details["presets"][0]["active_preset"],
        8
    );

    // PresetQuery reflects 1 (default), 5 (MainGate), 8 (Lobby), without deleted 2
    let preset_query2 = format!(
        "<Query><CmdType>PresetQuery</CmdType><SN>25</SN><DeviceID>{DEVICE}</DeviceID></Query>"
    );
    send(
        &platform,
        peer,
        &request("MESSAGE", "preset-q2", 1, None, &preset_query2),
    )
    .await;
    let (pq2_ack, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("preset-q2")).await;
    assert!(ok(&pq2_ack));
    let (pq2_resp, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>PresetQuery</CmdType>") && m.body.contains("<SN>25</SN>")
    })
    .await;
    assert!(pq2_resp.body.contains("<PresetList Num=\"3\">"));
    assert!(
        pq2_resp
            .body
            .contains("<PresetID>5</PresetID><PresetName>MainGate</PresetName>")
    );
    assert!(
        pq2_resp
            .body
            .contains("<PresetID>8</PresetID><PresetName>Lobby</PresetName>")
    );
    assert!(!pq2_resp.body.contains("<PresetID>2</PresetID>"));
    send(&platform, peer, &reply(&pq2_resp, "200 OK").serialize()).await;

    send(
        &platform,
        peer,
        &request(
            "INVITE",
            "wrong-destination",
            1,
            None,
            &sdp("127.0.0.2", port),
        ),
    )
    .await;
    let (refused, _) = recv(&platform, |m| {
        m.get_header("Call-ID") == Some("wrong-destination")
    })
    .await;
    assert_eq!(refused.status_code.unwrap().code(), 488);

    // SIP from a different socket, even on the same IP, cannot trigger a response or a stream.
    let untrusted = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    send(
        &untrusted,
        peer,
        &request("INVITE", "untrusted", 1, None, &sdp("127.0.0.1", port)),
    )
    .await;
    assert!(
        timeout(Duration::from_millis(150), platform.recv_from(&mut packet))
            .await
            .is_err()
    );
    assert!(
        !instance.snapshot().await.details["streaming"]
            .as_bool()
            .unwrap()
    );

    let invite = request("INVITE", "live", 1, None, &sdp("127.0.0.1", port));
    send(&platform, peer, &invite).await;
    let (answer, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("live")).await;
    assert!(ok(&answer));
    assert!(answer.body.contains("a=rtpmap:96 PS/90000"));
    let tag = parameter(answer.get_header("To").unwrap(), "tag").unwrap();
    send(&platform, peer, &invite).await;
    let (duplicate, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("live")).await;
    assert_eq!(duplicate.get_header("To"), answer.get_header("To"));
    assert_eq!(duplicate.body, answer.body);
    send(
        &platform,
        peer,
        &request("ACK", "live", 1, Some("incorrect"), ""),
    )
    .await;
    assert!(
        timeout(Duration::from_millis(150), media.recv_from(&mut packet))
            .await
            .is_err()
    );
    send(&platform, peer, &request("ACK", "live", 1, Some(tag), "")).await;
    for i in 0..2 {
        let mut ps = Vec::new();
        loop {
            let (n, source) = timeout(Duration::from_secs(2), media.recv_from(&mut packet))
                .await
                .unwrap()
                .unwrap();
            assert!(answer.body.contains(&format!("m=video {} ", source.port())));
            assert!(n > 12);
            assert_eq!(packet[0], 0x80);
            assert_eq!(packet[1] & 127, 96);
            assert_eq!(
                u32::from_be_bytes(packet[4..8].try_into().unwrap()),
                i as u32 * 9000
            );
            assert_eq!(u32::from_be_bytes(packet[8..12].try_into().unwrap()), 777);
            ps.extend_from_slice(&packet[12..n]);
            if packet[1] >> 7 == 1 {
                break;
            }
        }
        assert_eq!(parse_ps_to_nal_units(&ps).unwrap(), sample()[i].nalus);
    }
    let snap = instance.snapshot().await;
    assert_eq!(snap.details["streaming"], true);
    let streams = snap.details["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0]["stream_type"], "Play");
    assert_eq!(streams[0]["channel_id"], DEVICE);
    assert_eq!(streams[0]["channel"], 1);
    assert_eq!(streams[0]["ssrc"], "0000000777");
    assert_eq!(streams[0]["protocol"], "UDP");
    assert_eq!(streams[0]["destination"], format!("127.0.0.1:{port}"));
    assert!(streams[0]["frames_sent"].as_u64().unwrap() >= 2);
    assert!(streams[0]["bytes_sent"].as_u64().unwrap() > 0);
    send(&platform, peer, &request("BYE", "live", 2, Some(tag), "")).await;
    let (bye, _) = recv(&platform, |m| m.get_header("CSeq") == Some("2 BYE")).await;
    assert!(ok(&bye));
    let after_bye = instance.snapshot().await;
    assert_eq!(after_bye.details["streaming"], false);
    assert!(after_bye.details["streams"].as_array().unwrap().is_empty());
    assert!(
        timeout(Duration::from_millis(200), media.recv_from(&mut packet))
            .await
            .is_err()
    );

    // Query RecordInfo (with GB2312 XML prolog) and verify simulated recording segments.
    let record_query = format!(
        "<?xml version=\"1.0\" encoding=\"GB2312\"?>\r\n<Query><CmdType>RecordInfo</CmdType><SN>42</SN><DeviceID>{DEVICE}</DeviceID><StartTime>2026-12-17T08:00:00</StartTime><EndTime>2026-12-17T10:00:00</EndTime><Type>all</Type></Query>"
    );
    send(
        &platform,
        peer,
        &request("MESSAGE", "rec-query", 1, None, &record_query),
    )
    .await;
    let (rec_ack, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("rec-query")).await;
    assert!(ok(&rec_ack));
    let (rec_resp, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>RecordInfo</CmdType>")
    })
    .await;
    assert!(rec_resp.body.contains("<SN>42</SN>"));
    assert!(rec_resp.body.contains("<RecordList Num="));
    assert!(
        rec_resp
            .body
            .contains("<StartTime>2026-12-17T08:00:00</StartTime>")
    );
    assert!(
        rec_resp
            .body
            .contains("<EndTime>2026-12-17T10:00:00</EndTime>")
    );
    send(&platform, peer, &reply(&rec_resp, "200 OK").serialize()).await;

    // Playback INVITE + MANSRTSP Scale (2x) + Pause + Resume + Seek + BYE
    let pb_media = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pb_port = pb_media.local_addr().unwrap().port();
    let pb_invite = request(
        "INVITE",
        "pb-1",
        1,
        None,
        &playback_sdp(
            "127.0.0.1",
            pb_port,
            1_765_958_400,
            1_765_962_000,
            1000000888,
        ),
    );
    send(&platform, peer, &pb_invite).await;
    let (pb_answer, _) = recv(&platform, |m| m.get_header("Call-ID") == Some("pb-1")).await;
    assert!(ok(&pb_answer));
    assert!(pb_answer.body.contains("s=Playback"));
    let pb_tag = parameter(pb_answer.get_header("To").unwrap(), "tag").unwrap();
    send(
        &platform,
        peer,
        &request("ACK", "pb-1", 1, Some(pb_tag), ""),
    )
    .await;

    // Wait for first RTP packet on playback socket
    let (n, _) = timeout(Duration::from_secs(2), pb_media.recv_from(&mut packet))
        .await
        .unwrap()
        .unwrap();
    assert!(n > 12);
    assert_eq!(
        u32::from_be_bytes(packet[8..12].try_into().unwrap()),
        1000000888
    );

    // Send MANSRTSP PLAY with Scale: 4.0 and Range: npt=120-
    let speed_body = "PLAY MANSRTSP/1.0\r\nCSeq: 2\r\nScale: 4.0\r\nRange: npt=120-\r\n";
    send(
        &platform,
        peer,
        &request("INFO", "pb-1", 2, Some(pb_tag), speed_body),
    )
    .await;
    let (info_ok, _) = recv(&platform, |m| m.get_header("CSeq") == Some("2 INFO")).await;
    assert!(ok(&info_ok));
    assert!(info_ok.body.contains("MANSRTSP/1.0 200 OK"));
    let pb_snap = instance.snapshot().await;
    assert_eq!(pb_snap.details["streams"][0]["stream_type"], "Playback");
    assert_eq!(pb_snap.details["streams"][0]["speed"], 4.0);
    assert_eq!(pb_snap.details["streams"][0]["paused"], false);

    // Send MANSRTSP PAUSE
    let pause_body = "PAUSE MANSRTSP/1.0\r\nCSeq: 3\r\nPauseTime: now\r\n";
    send(
        &platform,
        peer,
        &request("INFO", "pb-1", 3, Some(pb_tag), pause_body),
    )
    .await;
    let (pause_ok, _) = recv(&platform, |m| m.get_header("CSeq") == Some("3 INFO")).await;
    assert!(ok(&pause_ok));
    let paused_snap = instance.snapshot().await;
    assert_eq!(paused_snap.details["streams"][0]["paused"], true);

    // Tear down playback with BYE
    send(
        &platform,
        peer,
        &request("BYE", "pb-1", 4, Some(pb_tag), ""),
    )
    .await;
    let (pb_bye, _) = recv(&platform, |m| m.get_header("CSeq") == Some("4 BYE")).await;
    assert!(ok(&pb_bye));
    assert!(
        instance.snapshot().await.details["streams"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let stopping = instance.stop();
    let platform_shutdown = async {
        let (deregister, _) = recv(&platform, |m| {
            m.method == Some(SipMethod::Register) && m.get_header("Expires") == Some("0")
        })
        .await;
        assert_eq!(
            deregister.get_header("Call-ID"),
            initial.get_header("Call-ID")
        );
        send(&platform, peer, &reply(&deregister, "200 OK").serialize()).await;
    };
    let (stopped, ()) = tokio::join!(stopping, platform_shutdown);
    stopped.unwrap();
    assert_eq!(instance.snapshot().await.status, "stopped");
}

async fn catalog_statuses(
    platform: &UdpSocket,
    peer: std::net::SocketAddr,
    sn: u32,
) -> Vec<(String, String)> {
    let query = format!(
        "<Query><CmdType>Catalog</CmdType><SN>{sn}</SN><DeviceID>{DEVICE}</DeviceID></Query>"
    );
    let call_id = format!("catalog-{sn}");
    send(
        platform,
        peer,
        &request("MESSAGE", &call_id, 1, None, &query),
    )
    .await;
    let (ack, _) = recv(platform, |m| {
        m.get_header("Call-ID") == Some(call_id.as_str())
    })
    .await;
    assert!(ok(&ack));
    let (catalog, _) = recv(platform, |m| m.body.contains("<CmdType>Catalog</CmdType>")).await;
    send(platform, peer, &reply(&catalog, "200 OK").serialize()).await;
    let doc = roxmltree::Document::parse(strip_xml_decl(&catalog.body)).unwrap();
    doc.descendants()
        .filter(|node| node.has_tag_name("Item"))
        .map(|item| {
            (
                xml_child_text(item, "DeviceID").unwrap().to_owned(),
                xml_child_text(item, "Status").unwrap().to_owned(),
            )
        })
        .collect()
}

async fn invite_to(
    platform: &UdpSocket,
    peer: std::net::SocketAddr,
    channel: &str,
    call: &str,
    offer: &str,
) -> SipMessage {
    send(
        platform,
        peer,
        &request_to(channel, "INVITE", call, 1, None, offer),
    )
    .await;
    recv(platform, |m| m.get_header("Call-ID") == Some(call))
        .await
        .0
}

#[tokio::test]
async fn loopback_channel_status_controls_catalog_and_live_only() {
    let platform = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config::parse(&json!({ "device_id": DEVICE, "channels": 2 })).unwrap();
    let channels = cfg.channel_ids();
    let instance = start(
        cfg,
        "camera".into(),
        operator(&platform.local_addr().unwrap().to_string()).unwrap(),
        StreamProfile::new(builtin_clip(), None, None),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();
    let (register, peer) = recv(&platform, |m| m.method == Some(SipMethod::Register)).await;
    send(&platform, peer, &reply(&register, "200 OK").serialize()).await;
    let (keepalive, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>Keepalive</CmdType>")
    })
    .await;
    send(&platform, peer, &reply(&keepalive, "200 OK").serialize()).await;

    let initial = instance.snapshot().await;
    assert_eq!(initial.details["channel_ids"], json!(channels));
    assert_eq!(initial.details["channel_online"], json!([true, true]));
    let both_online = [
        (channels[0].clone(), "ON".to_owned()),
        (channels[1].clone(), "ON".to_owned()),
    ];
    assert_eq!(catalog_statuses(&platform, peer, 1).await, both_online);
    for invalid in [
        json!({ "channel": 0, "online": false }),
        json!({ "channel": 3, "online": false }),
        json!({ "channel": 1.5, "online": false }),
        json!({ "channel": 1, "online": "false" }),
        json!({ "channel": 1 }),
        json!({ "online": false }),
        json!({ "channel": 1, "online": false, "extra": true }),
    ] {
        assert!(matches!(
            instance.action("toggle_channel_status", invalid).await,
            Err(DriverError::Invalid(_))
        ));
    }

    let live_1 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let live_2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let playback = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let live_offer = sdp("127.0.0.1", live_2.local_addr().unwrap().port());
    let playback_offer = playback_sdp(
        "127.0.0.1",
        playback.local_addr().unwrap().port(),
        1_765_958_400,
        1_765_962_000,
        1_000_000_888,
    );
    for (channel, call, offer, media) in [
        (
            &channels[0],
            "live-1",
            sdp("127.0.0.1", live_1.local_addr().unwrap().port()),
            &live_1,
        ),
        (&channels[1], "live-2", live_offer.clone(), &live_2),
        (&channels[1], "playback", playback_offer.clone(), &playback),
    ] {
        let answer = invite_to(&platform, peer, channel, call, &offer).await;
        assert!(ok(&answer));
        let tag = parameter(answer.get_header("To").unwrap(), "tag").unwrap();
        send(
            &platform,
            peer,
            &request_to(channel, "ACK", call, 1, Some(tag), ""),
        )
        .await;
        let mut packet = [0; 1500];
        timeout(Duration::from_secs(2), media.recv_from(&mut packet))
            .await
            .unwrap()
            .unwrap();
    }
    let live = instance.snapshot().await;
    assert_eq!(live.details["active_streams"], 3);
    for stream in live.details["streams"].as_array().unwrap() {
        let expected = if stream["call_id"] == "live-1" { 1 } else { 2 };
        assert_eq!(stream["channel"], expected);
    }

    instance
        .action(
            "toggle_channel_status",
            json!({ "channel": 2, "online": false }),
        )
        .await
        .unwrap();
    let offline = instance.snapshot().await;
    assert_eq!(offline.details["channel_online"], json!([true, false]));
    let mut calls: Vec<_> = offline.details["streams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stream| stream["call_id"].as_str().unwrap())
        .collect();
    calls.sort_unstable();
    assert_eq!(calls, ["live-1", "playback"]);
    assert_eq!(
        catalog_statuses(&platform, peer, 2).await,
        [
            (channels[0].clone(), "ON".to_owned()),
            (channels[1].clone(), "OFF".to_owned())
        ]
    );

    for (call, offer, expected_code) in [
        ("offline-live", &live_offer, 480),
        ("offline-playback", &playback_offer, 200),
    ] {
        let answer = invite_to(&platform, peer, &channels[1], call, offer).await;
        assert_eq!(answer.status_code.unwrap().code(), expected_code);
    }

    instance
        .action(
            "toggle_channel_status",
            json!({ "channel": 2, "online": true }),
        )
        .await
        .unwrap();
    assert_eq!(
        instance.snapshot().await.details["channel_online"],
        json!([true, true])
    );
    assert_eq!(catalog_statuses(&platform, peer, 3).await, both_online);
    let answer = invite_to(&platform, peer, &channels[1], "restored-live", &live_offer).await;
    assert!(ok(&answer));

    let platform_shutdown = async {
        let (deregister, _) = recv(&platform, |m| {
            m.method == Some(SipMethod::Register) && m.get_header("Expires") == Some("0")
        })
        .await;
        send(&platform, peer, &reply(&deregister, "200 OK").serialize()).await;
    };
    let (stopped, ()) = tokio::join!(instance.stop(), platform_shutdown);
    stopped.unwrap();
}

#[tokio::test]
async fn tcp_passive_mode_and_audio_ps_stream_work_in_port_range() {
    let platform = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let platform_addr = platform.local_addr().unwrap().to_string();
    let mut op = operator(&platform_addr).unwrap();
    op.port_pool = PortPool::new(41_000, 41_100).unwrap();

    let cfg = Config {
        device_id: DEVICE.into(),
        channels: 1,
        transport: Some("udp".into()),
        local_port: 0,
        upstream_host: None,
        upstream_port: None,
        upstream: None,
        platform_id: None,
        domain: None,
        password: None,
        media_file: None,
        fps: Some(15),
        bitrate_kbps: None,
        audio_mode: Some("force_pcma".into()),
        media_port_min: Some(41_000),
        media_port_max: Some(41_100),
        channel_media: Vec::new(),
        fault: None,
    };
    let profile = StreamProfile::with_audio(
        builtin_clip(),
        Some(15),
        None,
        sim_media::AudioMode::ForcePcma,
    );
    let router = ChannelMediaRouter::single(Arc::new(MediaLibrary::in_memory()), profile);
    let instance = start_with_router(
        cfg,
        "PassiveCam".into(),
        op,
        None,
        router,
        SharedFaultProfile::default(),
        None,
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();

    // Register without challenge
    let (reg, peer) = recv(&platform, |m| m.method == Some(SipMethod::Register)).await;
    send(&platform, peer, &reply(&reg, "200 OK").serialize()).await;

    // Send INVITE offering TCP active (platform connects to device's passive listener)
    let passive_offer = format!(
        "v=0\r\no={PLATFORM} 0 0 IN IP4 127.0.0.1\r\ns=Play\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=video 9 TCP/RTP/AVP 96\r\na=recvonly\r\na=setup:active\r\na=rtpmap:96 PS/90000\r\ny=0000000888\r\n"
    );
    send(
        &platform,
        peer,
        &request("INVITE", "tcp-passive-call", 1, None, &passive_offer),
    )
    .await;
    let (answer, _) = recv(&platform, ok).await;
    assert!(answer.body.contains("a=setup:passive"));
    let ans_sdp = SdpSession::parse(&answer.body).unwrap();
    let listen_port = ans_sdp.media[0].port;
    assert!(
        (41_000..=41_100).contains(&listen_port),
        "port {listen_port} outside pool"
    );
    let to_tag = parameter(answer.get_header("To").unwrap(), "tag").unwrap();
    send(
        &platform,
        peer,
        &request("ACK", "tcp-passive-call", 1, Some(to_tag), ""),
    )
    .await;

    // Platform actively connects to device's passive TCP media listener and reads RFC 4571 framed RTP/PS
    let mut media_tcp = timeout(
        Duration::from_secs(2),
        TcpStream::connect(("127.0.0.1", listen_port)),
    )
    .await
    .unwrap()
    .unwrap();

    let mut len_buf = [0u8; 2];
    timeout(Duration::from_secs(2), media_tcp.read_exact(&mut len_buf))
        .await
        .unwrap()
        .unwrap();
    let pkt_len = u16::from_be_bytes(len_buf) as usize;
    assert!(pkt_len > 12);
    let mut rtp = vec![0u8; pkt_len];
    timeout(Duration::from_secs(2), media_tcp.read_exact(&mut rtp))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rtp[0], 0x80);
    assert_eq!(rtp[1] & 0x7f, 96);

    // Check snapshot reflects TCP-Passive and H264+PCMA/PS
    tokio::time::sleep(Duration::from_millis(80)).await;
    let snap = instance.snapshot().await;
    assert_eq!(snap.details["codec"], "H264+PCMA/PS");
    assert_eq!(snap.details["streams"][0]["protocol"], "TCP-Passive");

    // Test set_fault_profile action on GB device
    let fault_res = instance
        .action(
            SET_FAULT_PROFILE,
            json!({ "enabled": true, "packet_loss_pct": 5.0 }),
        )
        .await
        .unwrap();
    assert_eq!(fault_res["enabled"], true);

    let platform_shutdown = async {
        let (deregister, _) = recv(&platform, |m| {
            m.method == Some(SipMethod::Register) && m.get_header("Expires") == Some("0")
        })
        .await;
        send(&platform, peer, &reply(&deregister, "200 OK").serialize()).await;
    };
    let (stopped, ()) = tokio::join!(instance.stop(), platform_shutdown);
    stopped.unwrap();
}

#[tokio::test]
async fn gb_alarm_udp_reports_channel_and_correlates_platform_responses() {
    let platform = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config::parse(&json!({ "device_id": DEVICE, "channels": 2 })).unwrap();
    let channel_id = cfg.channel_ids()[1].clone();
    let instance = start(
        cfg,
        "camera".into(),
        operator(&platform.local_addr().unwrap().to_string()).unwrap(),
        StreamProfile::new(builtin_clip(), None, None),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();
    let (register, peer) = recv(&platform, |m| m.method == Some(SipMethod::Register)).await;
    let trigger = |params| instance.action("trigger_gb_alarm", params);
    let params = json!({"event_type": "intrusion", "channel": 2, "priority": 1, "description": "门口 & <北侧>"});
    assert!(
        trigger(params.clone())
            .await
            .unwrap_err()
            .to_string()
            .contains("尚未注册")
    );
    send(&platform, peer, &reply(&register, "200 OK").serialize()).await;
    let (keepalive, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>Keepalive</CmdType>")
    })
    .await;
    send(&platform, peer, &reply(&keepalive, "200 OK").serialize()).await;

    assert!(trigger(json!({"event_type": "unknown"})).await.is_err());
    assert!(
        trigger(json!({"event_type": "motion_detection", "priority": 0}))
            .await
            .is_err()
    );
    assert!(
        trigger(json!({"event_type": "motion_detection", "channel": 3}))
            .await
            .is_err()
    );
    assert!(
        trigger(json!({"event_type": "motion_detection", "upstream": "127.0.0.1:9999"}))
            .await
            .is_err()
    );
    instance
        .action(
            "toggle_channel_status",
            json!({"channel": 1, "online": false}),
        )
        .await
        .unwrap();
    assert!(
        trigger(json!({"event_type": "motion_detection"}))
            .await
            .unwrap_err()
            .to_string()
            .contains("离线")
    );

    let report = trigger(params).await.unwrap();
    let mut buf = [0; MAX_SIP];
    let (n, source) = timeout(Duration::from_secs(2), platform.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(source, peer);
    let frame = &buf[..n];
    let separator = frame.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    assert!(std::str::from_utf8(&frame[separator..]).is_err());
    let (decoded, _, had_errors) = encoding_rs::GB18030.decode(&frame[separator..]);
    assert!(!had_errors);
    assert!(decoded.starts_with("<?xml version=\"1.0\" encoding=\"GB18030\"?>"));
    let alarm = parse_sip(frame).expect("SIP framing and wire Content-Length are valid");
    assert_eq!(alarm.method, Some(SipMethod::Message));
    assert_eq!(
        alarm.get_header("Content-Type"),
        Some("Application/MANSCDP+xml")
    );
    assert!(
        alarm
            .get_header("From")
            .unwrap()
            .starts_with(&format!("<sip:{DEVICE}@"))
    );
    let document = roxmltree::Document::parse(strip_xml_decl(&decoded)).unwrap();
    let root = document.root_element();
    let sn = report["sn"].to_string();
    assert!(root.has_tag_name("Notify"));
    assert_eq!(xml_child_text(root, "CmdType"), Some("Alarm"));
    assert_eq!(xml_child_text(root, "SN"), Some(sn.as_str()));
    assert_eq!(xml_child_text(root, "DeviceID"), Some(channel_id.as_str()));
    assert_eq!(xml_child_text(root, "AlarmPriority"), Some("1"));
    assert_eq!(xml_child_text(root, "AlarmMethod"), Some("5"));
    assert!(parse_gb_datetime(xml_child_text(root, "AlarmTime").unwrap()).is_some());
    assert_eq!(
        xml_child_text(root, "AlarmDescription"),
        Some("门口 & <北侧>")
    );
    let info = root
        .children()
        .find(|node| node.has_tag_name("Info"))
        .unwrap();
    assert_eq!(xml_child_text(info, "AlarmType"), Some("6"));
    let parameter = info
        .children()
        .find(|node| node.has_tag_name("AlarmTypeParam"))
        .unwrap();
    assert_eq!(xml_child_text(parameter, "EventType"), Some("1"));

    // A SIP reply and a separate business response are independent.
    send(&platform, peer, &reply(&alarm, "200 OK").serialize()).await;
    for (call_id, body_id, expected) in [
        ("unmatched-alarm", DEVICE, Value::Null),
        ("matched-alarm", channel_id.as_str(), json!("OK")),
    ] {
        let body = format!(
            "<Response><CmdType>Alarm</CmdType><SN>{sn}</SN><DeviceID>{body_id}</DeviceID><Result>OK</Result></Response>"
        );
        send(
            &platform,
            peer,
            &request("MESSAGE", call_id, 50, None, &body),
        )
        .await;
        recv(&platform, |m| {
            ok(m) && m.get_header("Call-ID") == Some(call_id)
        })
        .await;
        let state = instance.snapshot().await;
        assert_eq!(state.details["gb_alarms"].as_array().unwrap().len(), 1);
        assert_eq!(state.details["gb_alarms"][0]["sip_status"], 200);
        assert_eq!(state.details["gb_alarms"][0]["platform_result"], expected);
    }
    instance.stop().await.unwrap();
}

#[tokio::test]
async fn gb_alarm_tcp_uses_the_registered_connection_and_reports_device_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config::parse(&json!({ "device_id": DEVICE })).unwrap();
    let mut op = operator(&listener.local_addr().unwrap().to_string()).unwrap();
    op.transport = SipTransport::Tcp;
    let instance = start(
        cfg,
        "camera".into(),
        op,
        StreamProfile::new(builtin_clip(), None, None),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();
    let (stream, _) = listener.accept().await.unwrap();
    let mut platform = SipLink::Tcp {
        stream,
        buf: Vec::new(),
    };
    let register = timeout(Duration::from_secs(2), platform.recv_message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(register.method, Some(SipMethod::Register));
    platform
        .send(reply(&register, "200 OK").serialize().as_bytes())
        .await
        .unwrap();
    let keepalive = timeout(Duration::from_secs(2), platform.recv_message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(keepalive.body.contains("<CmdType>Keepalive</CmdType>"));
    platform
        .send(reply(&keepalive, "200 OK").serialize().as_bytes())
        .await
        .unwrap();

    let report = instance
        .action("trigger_gb_alarm", json!({"event_type": "fan_failure"}))
        .await
        .unwrap();
    let alarm = timeout(Duration::from_secs(2), platform.recv_message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(alarm.method, Some(SipMethod::Message));
    assert!(alarm.get_header("Via").unwrap().starts_with("SIP/2.0/TCP "));
    assert!(alarm.body.contains("<AlarmMethod>6</AlarmMethod>"));
    assert!(alarm.body.contains("<Info><AlarmType>2</AlarmType></Info>"));
    assert!(!alarm.body.contains("AlarmDescription"));
    assert_eq!(report["channel"], 1);
    assert_eq!(report["priority"], 2);
    assert_eq!(report["alarm_method"], 6);
    assert_eq!(report["alarm_type"], 2);
    instance.stop().await.unwrap();
}

#[tokio::test]
async fn start_with_channel_online_applies_initial_offline_state() {
    let platform = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config::parse(&json!({ "device_id": DEVICE, "channels": 3 })).unwrap();
    let channels = cfg.channel_ids();
    let router = ChannelMediaRouter::single(
        Arc::new(MediaLibrary::in_memory()),
        StreamProfile::new(builtin_clip(), None, None),
    );
    let instance = start_with_router(
        cfg,
        "camera".into(),
        operator(&platform.local_addr().unwrap().to_string()).unwrap(),
        None,
        router,
        SharedFaultProfile::default(),
        Some(&[false, true, false]),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();
    let (register, peer) = recv(&platform, |m| m.method == Some(SipMethod::Register)).await;
    send(&platform, peer, &reply(&register, "200 OK").serialize()).await;
    let (keepalive, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>Keepalive</CmdType>")
    })
    .await;
    send(&platform, peer, &reply(&keepalive, "200 OK").serialize()).await;

    assert_eq!(
        instance.snapshot().await.details["channel_online"],
        json!([false, true, false])
    );
    assert_eq!(
        catalog_statuses(&platform, peer, 1).await,
        vec![
            (channels[0].clone(), "OFF".to_owned()),
            (channels[1].clone(), "ON".to_owned()),
            (channels[2].clone(), "OFF".to_owned()),
        ]
    );

    let platform_shutdown = async {
        let (deregister, _) = recv(&platform, |m| {
            m.method == Some(SipMethod::Register) && m.get_header("Expires") == Some("0")
        })
        .await;
        send(&platform, peer, &reply(&deregister, "200 OK").serialize()).await;
    };
    let (stopped, ()) = tokio::join!(instance.stop(), platform_shutdown);
    stopped.unwrap();
}

#[test]
fn non_ascii_ptz_and_datetime_do_not_panic() {
    assert_eq!(parse_ptz_cmd("你好你好你a"), None);
    assert_eq!(parse_ptz_cmd("A50F0181你好"), None);
    assert_eq!(parse_gb_datetime("你好你好你好你好你好你好"), None);
    assert_eq!(parse_gb_datetime("2026年12月17日T08:00:00"), None);
    assert_eq!(parse_gb_datetime("2026/12/17T08:00:00"), None);
    let parsed = parse_gb_datetime("2026-12-17T08:00:00Z").unwrap();
    assert_eq!(parsed.1, "Z");
}

#[test]
fn extract_tcp_sip_handles_keepalive_and_non_utf8_headers() {
    let valid = request("OPTIONS", "opt-1", 1, None, "");
    let mut buf = Vec::new();
    buf.extend_from_slice(b"\r\n\r\n");
    buf.extend_from_slice(valid.as_bytes());
    assert!(matches!(extract_tcp_sip(&mut buf), TcpSipFrame::Ignored));
    assert!(matches!(extract_tcp_sip(&mut buf), TcpSipFrame::Ignored));
    match extract_tcp_sip(&mut buf) {
        TcpSipFrame::Message(msg) => assert_eq!(msg.get_header("Call-ID"), Some("opt-1")),
        _ => panic!("expected parsed SIP message after keepalive"),
    }
    assert!(matches!(extract_tcp_sip(&mut buf), TcpSipFrame::NeedMore));

    let mut bad_buf = Vec::new();
    bad_buf.extend_from_slice(b"\xff\xfe\xfd\r\n\r\n");
    bad_buf.extend_from_slice(valid.as_bytes());
    assert!(matches!(
        extract_tcp_sip(&mut bad_buf),
        TcpSipFrame::Ignored
    ));
    match extract_tcp_sip(&mut bad_buf) {
        TcpSipFrame::Message(msg) => assert_eq!(msg.get_header("Call-ID"), Some("opt-1")),
        _ => panic!("expected parsed SIP message after invalid UTF-8 header"),
    }
}

#[tokio::test]
async fn tcp_sip_invite_contact_has_transport_tcp_and_reconnect_stop_is_fast() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = Config::parse(&json!({ "device_id": DEVICE, "local_port": 0 })).unwrap();
    let mut op = operator(&addr.to_string()).unwrap();
    op.transport = SipTransport::Tcp;
    let instance = start(
        cfg,
        "tcp-cam".into(),
        op,
        StreamProfile::new(builtin_clip(), None, None),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();

    // First TCP connection: register and verify INVITE 200 OK Contact includes ;transport=tcp
    let (stream1, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut link1 = SipLink::Tcp {
        stream: stream1,
        buf: Vec::new(),
    };
    let reg1 = timeout(Duration::from_secs(2), link1.recv_message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reg1.method, Some(SipMethod::Register));
    link1
        .send(reply(&reg1, "200 OK").serialize().as_bytes())
        .await
        .unwrap();
    let ka1 = timeout(Duration::from_secs(2), link1.recv_message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    link1
        .send(reply(&ka1, "200 OK").serialize().as_bytes())
        .await
        .unwrap();

    let media = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let inv = format!(
        "INVITE sip:{DEVICE}@{REALM} SIP/2.0\r\nVia: SIP/2.0/TCP 127.0.0.1;branch=z9hG4bKtcpinv1;rport\r\nFrom: <sip:{PLATFORM}@{REALM}>;tag=tcpfrom\r\nTo: <sip:{DEVICE}@{REALM}>\r\nCall-ID: tcp-inv-1\r\nCSeq: 1 INVITE\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{}",
        sdp("127.0.0.1", media.local_addr().unwrap().port()).len(),
        sdp("127.0.0.1", media.local_addr().unwrap().port())
    );
    link1.send(inv.as_bytes()).await.unwrap();
    let ans = timeout(Duration::from_secs(2), link1.recv_message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(ok(&ans));
    assert!(
        ans.get_header("Contact")
            .unwrap_or_default()
            .contains(";transport=tcp"),
        "expected ;transport=tcp in Contact header: {:?}",
        ans.get_header("Contact")
    );

    // Drop first TCP connection and verify device reconnects and re-registers cleanly
    drop(link1);
    let (stream2, _) = timeout(Duration::from_secs(4), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut link2 = SipLink::Tcp {
        stream: stream2,
        buf: Vec::new(),
    };
    let reg2 = timeout(Duration::from_secs(2), link2.recv_message())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reg2.method, Some(SipMethod::Register));

    // Drop connection and listener while device enters reconnect backoff, then stop immediately
    drop(link2);
    drop(listener);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let started = Instant::now();
    instance.stop().await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stop should interrupt TCP reconnect immediately"
    );
}

#[tokio::test]
async fn playback_completion_sends_in_dialog_media_status_121() {
    let platform = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let media = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config::parse(&json!({ "device_id": DEVICE, "fps": 10 })).unwrap();
    let instance = start(
        cfg,
        "pb-end-cam".into(),
        operator(&platform.local_addr().unwrap().to_string()).unwrap(),
        StreamProfile::new(builtin_clip(), Some(10), None),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();
    let (reg, peer) = recv(&platform, |m| m.method == Some(SipMethod::Register)).await;
    send(&platform, peer, &reply(&reg, "200 OK").serialize()).await;
    let (ka, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>Keepalive</CmdType>")
    })
    .await;
    send(&platform, peer, &reply(&ka, "200 OK").serialize()).await;

    // 1-second playback that finishes quickly
    let offer = playback_sdp(
        "127.0.0.1",
        media.local_addr().unwrap().port(),
        1_765_958_400,
        1_765_958_401,
        1_000_000_999,
    );
    let answer = invite_to(&platform, peer, DEVICE, "pb-finish", &offer).await;
    assert!(ok(&answer));
    let to_tag = parameter(answer.get_header("To").unwrap(), "tag")
        .unwrap()
        .to_owned();
    send(
        &platform,
        peer,
        &request("ACK", "pb-finish", 1, Some(&to_tag), ""),
    )
    .await;

    let (notify, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>MediaStatus</CmdType>")
            && m.body.contains("<NotifyType>121</NotifyType>")
    })
    .await;
    assert_eq!(notify.get_header("Call-ID"), Some("pb-finish"));
    assert_eq!(
        notify.get_header("From").and_then(|v| parameter(v, "tag")),
        Some(to_tag.as_str())
    );
    assert_eq!(
        notify.get_header("To").and_then(|v| parameter(v, "tag")),
        Some("loopback")
    );
    instance.stop().await.unwrap();
}

#[tokio::test]
async fn deregister_skips_100_trying_and_completes_digest_challenge() {
    let platform = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = Config::parse(&json!({ "device_id": DEVICE })).unwrap();
    let instance = start(
        cfg,
        "dereg-cam".into(),
        operator(&platform.local_addr().unwrap().to_string()).unwrap(),
        StreamProfile::new(builtin_clip(), None, None),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();
    let (reg, peer) = recv(&platform, |m| m.method == Some(SipMethod::Register)).await;
    send(&platform, peer, &reply(&reg, "200 OK").serialize()).await;
    let (ka, _) = recv(&platform, |m| {
        m.body.contains("<CmdType>Keepalive</CmdType>")
    })
    .await;
    send(&platform, peer, &reply(&ka, "200 OK").serialize()).await;

    let stopping = instance.stop();
    let platform_side = async {
        let (dereg1, _) = recv(&platform, |m| {
            m.method == Some(SipMethod::Register)
                && m.get_header("Expires") == Some("0")
                && m.get_header("Authorization").is_none()
        })
        .await;
        // Send provisional 100 Trying first, then 401 Unauthorized
        send(&platform, peer, &reply(&dereg1, "100 Trying").serialize()).await;
        let mut challenge = reply(&dereg1, "401 Unauthorized");
        challenge.headers.push((
            "WWW-Authenticate".into(),
            format!("Digest realm=\"{REALM}\", nonce=\"{NONCE}\", algorithm=MD5, qop=\"auth\""),
        ));
        send(&platform, peer, &challenge.serialize()).await;
        let (dereg2, _) = recv(&platform, |m| {
            m.method == Some(SipMethod::Register)
                && m.get_header("Expires") == Some("0")
                && m.get_header("Authorization").is_some()
        })
        .await;
        send(&platform, peer, &reply(&dereg2, "100 Trying").serialize()).await;
        send(&platform, peer, &reply(&dereg2, "200 OK").serialize()).await;
    };
    let (res, ()) = tokio::join!(stopping, platform_side);
    res.unwrap();
}

#[tokio::test]
async fn catalog_batches_tcp_active_port_pool_and_global_settings_reload() {
    let platform1 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let platform2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let p1_addr = platform1.local_addr().unwrap();
    let p2_addr = platform2.local_addr().unwrap();

    let gb_settings = Arc::new(RwLock::new(GbSettings {
        upstream_host: "127.0.0.1".into(),
        upstream_port: p1_addr.port(),
        upstream: p1_addr.to_string(),
        platform_id: PLATFORM.into(),
        domain: REALM.into(),
        password: String::new(),
        transport: "udp".into(),
        media_port_min: 42_100,
        media_port_max: 42_150,
    }));
    let cfg = Config::parse(&json!({ "device_id": DEVICE, "channels": 6 })).unwrap();
    let op = Operator::resolve(&cfg, &gb_settings.read().unwrap()).unwrap();
    let router = ChannelMediaRouter::single(
        Arc::new(MediaLibrary::in_memory()),
        StreamProfile::new(builtin_clip(), Some(15), None),
    );
    let instance = start_with_router(
        cfg,
        "batch-cam".into(),
        op,
        Some(Arc::clone(&gb_settings)),
        router,
        SharedFaultProfile::default(),
        None,
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(TrafficMeter::default()),
    )
    .await
    .unwrap();

    let (reg, peer) = recv(&platform1, |m| m.method == Some(SipMethod::Register)).await;
    send(&platform1, peer, &reply(&reg, "200 OK").serialize()).await;
    let (ka, _) = recv(&platform1, |m| {
        m.body.contains("<CmdType>Keepalive</CmdType>")
    })
    .await;
    send(&platform1, peer, &reply(&ka, "200 OK").serialize()).await;

    // 1. Catalog batching: 6 channels split into 4 + 2 across 2 MESSAGEs
    let query = format!(
        "<Query><CmdType>Catalog</CmdType><SN>77</SN><DeviceID>{DEVICE}</DeviceID></Query>"
    );
    send(
        &platform1,
        peer,
        &request("MESSAGE", "cat-batch", 1, None, &query),
    )
    .await;
    let (ack, _) = recv(&platform1, |m| m.get_header("Call-ID") == Some("cat-batch")).await;
    assert!(ok(&ack));
    let mut batch_counts = Vec::new();
    for _ in 0..2 {
        let (cat, _) = recv(&platform1, |m| {
            m.body.contains("<CmdType>Catalog</CmdType>") && m.body.contains("<SN>77</SN>")
        })
        .await;
        assert!(cat.body.contains("<SumNum>6</SumNum>"));
        let doc = roxmltree::Document::parse(strip_xml_decl(&cat.body)).unwrap();
        let count = doc.descendants().filter(|n| n.has_tag_name("Item")).count();
        batch_counts.push(count);
        send(&platform1, peer, &reply(&cat, "200 OK").serialize()).await;
    }
    assert_eq!(batch_counts, vec![4, 2]);

    // 2. TCP active push connects asynchronously in media worker and respects media port pool
    let tcp_sink = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sink_port = tcp_sink.local_addr().unwrap().port();
    let tcp_active_offer = format!(
        "v=0\r\no={PLATFORM} 0 0 IN IP4 127.0.0.1\r\ns=Play\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=video {sink_port} TCP/RTP/AVP 96\r\na=recvonly\r\na=setup:passive\r\na=rtpmap:96 PS/90000\r\ny=0000000555\r\n"
    );
    let answer = invite_to(&platform1, peer, DEVICE, "tcp-active-1", &tcp_active_offer).await;
    assert!(ok(&answer));
    assert!(answer.body.contains("a=setup:active"));
    let ans_sdp = SdpSession::parse(&answer.body).unwrap();
    let advertised_port = ans_sdp.media[0].port;
    assert!((42_100..=42_150).contains(&advertised_port));
    let to_tag = parameter(answer.get_header("To").unwrap(), "tag").unwrap();
    send(
        &platform1,
        peer,
        &request("ACK", "tcp-active-1", 1, Some(to_tag), ""),
    )
    .await;
    let (mut conn, remote_addr) = timeout(Duration::from_secs(2), tcp_sink.accept())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remote_addr.port(), advertised_port);
    let mut len_buf = [0u8; 2];
    timeout(Duration::from_secs(2), conn.read_exact(&mut len_buf))
        .await
        .unwrap()
        .unwrap();
    assert!(u16::from_be_bytes(len_buf) > 12);

    // 3. Global GbSettings hot-reload switches upstream to platform2 and re-registers
    {
        let mut g = gb_settings.write().unwrap();
        g.upstream_port = p2_addr.port();
        g.upstream = p2_addr.to_string();
    }
    let (reg2, peer2) = recv(&platform2, |m| m.method == Some(SipMethod::Register)).await;
    send(&platform2, peer2, &reply(&reg2, "200 OK").serialize()).await;
    let snap = instance.snapshot().await;
    assert_eq!(snap.details["upstream_port"], p2_addr.port());

    instance.stop().await.unwrap();
}
