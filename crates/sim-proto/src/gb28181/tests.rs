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
        upstream: "127.0.0.1:5060".into(),
        platform_id: PLATFORM.into(),
        domain: REALM.into(),
        password: "global-pass".into(),
        transport: "udp".into(),
    };
    let cfg = Config {
        device_id: DEVICE.into(),
        channels: 4,
        transport: Some("tcp".into()),
        upstream: Some("127.0.0.1:5061".into()),
        platform_id: None,
        domain: None,
        password: Some("dev-pass".into()),
        media_file: None,
        fps: None,
        bitrate_kbps: None,
    };
    let resolved = Operator::resolve(&cfg, &global).unwrap();
    assert_eq!(resolved.upstream.port(), 5061);
    assert_eq!(resolved.platform_id, PLATFORM);
    assert_eq!(resolved.password.as_deref(), Some("dev-pass"));
    assert_eq!(resolved.transport, SipTransport::Tcp);
}

fn request(method: &str, call: &str, cseq: u32, to_tag: Option<&str>, body: &str) -> String {
    let tag = to_tag.map(|t| format!(";tag={t}")).unwrap_or_default();
    let content_type = match method {
        "INVITE" => "Content-Type: application/sdp\r\n",
        "MESSAGE" => "Content-Type: Application/MANSCDP+xml\r\n",
        _ => "",
    };
    format!(
        "{method} sip:{DEVICE}@{REALM} SIP/2.0\r\nVia: SIP/2.0/UDP 127.0.0.1;branch=z9hG4bK{call}{cseq};rport\r\nFrom: <sip:{PLATFORM}@{REALM}>;tag=loopback\r\nTo: <sip:{DEVICE}@{REALM}>{tag}\r\nCall-ID: {call}\r\nCSeq: {cseq} {method}\r\n{content_type}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn sdp(ip: &str, port: u16) -> String {
    format!(
        "v=0\r\no={PLATFORM} 0 0 IN IP4 {ip}\r\ns=Play\r\nc=IN IP4 {ip}\r\nt=0 0\r\nm=video {port} RTP/AVP 96\r\na=recvonly\r\na=rtpmap:96 PS/90000\r\ny=0000000777\r\n"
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
            upstream: None,
            platform_id: None,
            domain: None,
            password: None,
            media_file: None,
            fps: None,
            bitrate_kbps: None,
        },
        "相机&<test>".into(),
        operator(&platform.local_addr().unwrap().to_string()).unwrap(),
        StreamProfile::new(builtin_clip(), None, None),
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
    send(&platform, peer, &reply(&catalog, "200 OK").serialize()).await;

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
    assert_eq!(instance.snapshot().await.details["streaming"], true);
    send(&platform, peer, &request("BYE", "live", 2, Some(tag), "")).await;
    let (bye, _) = recv(&platform, |m| m.get_header("CSeq") == Some("2 BYE")).await;
    assert!(ok(&bye));
    assert_eq!(instance.snapshot().await.details["streaming"], false);
    assert!(
        timeout(Duration::from_millis(200), media.recv_from(&mut packet))
            .await
            .is_err()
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
