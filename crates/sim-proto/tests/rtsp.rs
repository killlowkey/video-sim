use std::io;
use std::time::Duration;

use serde_json::{Value, json};
use sim_proto::drivers;
use sim_sdk::{DeviceInstance, DeviceSpec, DriverError};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

const TOGGLE_CHANNEL_STATUS: &str = "toggle_channel_status";
const TCP_TRANSPORT: &str = "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n";

async fn start_driver(driver_id: &str, config: Value) -> Box<dyn DeviceInstance> {
    let driver = drivers()
        .into_iter()
        .find(|d| d.descriptor().id == driver_id)
        .unwrap();
    let desc = driver.descriptor();
    let toggle = desc
        .actions
        .iter()
        .find(|action| action.id == TOGGLE_CHANNEL_STATUS)
        .unwrap();
    assert_eq!(
        toggle.input_schema["required"],
        json!(["channel", "online"])
    );
    driver
        .start(DeviceSpec {
            id: format!("test-{driver_id}"),
            name: "Loopback camera".into(),
            driver: driver_id.into(),
            config,
        })
        .await
        .unwrap()
}

async fn start() -> (Box<dyn DeviceInstance>, String) {
    let instance = start_driver("rtsp", json!({"port": 0})).await;
    let snapshot = instance.snapshot().await;
    assert_eq!(snapshot.status, "running");
    let url = snapshot.details["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("rtsp://127.0.0.1:"));
    (instance, url)
}

async fn send(stream: &mut BufReader<TcpStream>, method: &str, url: &str, cseq: u8, headers: &str) {
    stream
        .write_all(format!("{method} {url} RTSP/1.0\r\nCSeq: {cseq}\r\n{headers}\r\n").as_bytes())
        .await
        .unwrap();
}

enum Reply {
    Text(String, String),
    Binary(u8, Vec<u8>),
}

async fn read_reply(stream: &mut BufReader<TcpStream>) -> io::Result<Reply> {
    let byte = stream.fill_buf().await?.first().copied();
    if byte == Some(b'$') {
        let mut header = [0; 4];
        stream.read_exact(&mut header).await?;
        let mut packet = vec![0; u16::from_be_bytes([header[2], header[3]]) as usize];
        stream.read_exact(&mut packet).await?;
        return Ok(Reply::Binary(header[1], packet));
    }
    let mut header = String::new();
    loop {
        let offset = header.len();
        if stream.read_line(&mut header).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if header[offset..] == *"\r\n" {
            break;
        }
    }
    let n = header
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let mut body = vec![0; n];
    stream.read_exact(&mut body).await?;
    Ok(Reply::Text(header, String::from_utf8(body).unwrap()))
}

async fn text(stream: &mut BufReader<TcpStream>) -> (String, String) {
    timeout(Duration::from_secs(2), async {
        loop {
            if let Reply::Text(header, body) = read_reply(stream).await.unwrap() {
                return (header, body);
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn rtsp_negotiates_video_and_tears_down_on_loopback() {
    let (instance, url) = start().await;
    let addr = url
        .strip_prefix("rtsp://")
        .unwrap()
        .strip_suffix("/live")
        .unwrap();
    let mut stream = BufReader::new(TcpStream::connect(addr).await.unwrap());
    send(&mut stream, "OPTIONS", "*", 1, "").await;
    let (headers, _) = text(&mut stream).await;
    assert!(headers.contains("CSeq: 1\r\n"));
    assert!(headers.contains("Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, GET_PARAMETER"));
    send(
        &mut stream,
        "DESCRIBE",
        &url,
        2,
        "Accept: application/sdp\r\n",
    )
    .await;
    let (headers, body) = text(&mut stream).await;
    assert!(headers.contains("Content-Type: application/sdp"));
    assert!(body.contains("H264/90000"));
    assert!(body.contains("sprop-parameter-sets"));
    let track = format!("{url}/trackID=0");
    send(
        &mut stream,
        "SETUP",
        &track,
        3,
        "Transport: RTP/AVP;multicast;client_port=5000-5001\r\n",
    )
    .await;
    assert!(
        text(&mut stream)
            .await
            .0
            .contains("461 Unsupported Transport")
    );
    send(
        &mut stream,
        "SETUP",
        &track,
        4,
        "Transport: RTP/AVP/TCP;unicast;interleaved=4-5\r\n",
    )
    .await;
    let response = text(&mut stream).await.0;
    let session = response
        .lines()
        .find_map(|line| line.strip_prefix("Session: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let session_header = format!("Session: {session}\r\n");
    send(&mut stream, "PLAY", &url, 5, "Session: invalid\r\n").await;
    assert!(text(&mut stream).await.0.contains("454 Session Not Found"));
    send(&mut stream, "PLAY", &url, 6, &session_header).await;
    assert!(text(&mut stream).await.0.contains("RTP-Info: url="));
    timeout(Duration::from_secs(2), async {
        let mut frames = 0;
        let mut rtcp = false;
        let mut timestamp = None;
        while frames < 2 || !rtcp {
            let Reply::Binary(channel, packet) = read_reply(&mut stream).await.unwrap() else {
                panic!("expected interleaved media")
            };
            if channel == 5 {
                assert_eq!(&packet[..4], &[0x80, 200, 0, 6]);
                rtcp = true;
            } else {
                assert_eq!(channel, 4);
                assert_eq!(packet[0], 0x80);
                assert_eq!(packet[1] & 127, 96);
                if packet[1] >> 7 == 1 {
                    let now = u32::from_be_bytes(packet[4..8].try_into().unwrap());
                    if let Some(previous) = timestamp {
                        assert_eq!(now.wrapping_sub(previous), 9000);
                    }
                    timestamp = Some(now);
                    frames += 1;
                }
            }
        }
    })
    .await
    .unwrap();
    // Exercise RTCP arriving on the same connection before the next request.
    stream
        .write_all(&[b'$', 5, 0, 8, 0x80, 201, 0, 1, 0, 0, 0, 1])
        .await
        .unwrap();
    send(&mut stream, "TEARDOWN", &url, 7, &session_header).await;
    assert!(text(&mut stream).await.0.starts_with("RTSP/1.0 200 OK"));
    assert!(
        matches!(read_reply(&mut stream).await, Err(error) if error.kind() == io::ErrorKind::UnexpectedEof)
    );
    instance.stop().await.unwrap();
    instance.stop().await.unwrap();
    assert_eq!(instance.snapshot().await.status, "stopped");
    assert!(TcpStream::connect(addr).await.is_err());
}

#[tokio::test]
async fn rtsp_channel_status_validates_and_resets_on_restart() {
    let (instance, url) = start().await;
    let details = instance.snapshot().await.details;
    assert_eq!(details["stream_urls"], json!([url]));
    assert_eq!(details["channel_online"], json!([true]));
    for params in [
        json!({"online": false}),
        json!({"channel": 1}),
        json!({"channel": 0, "online": false}),
        json!({"channel": 2, "online": false}),
        json!({"channel": "1", "online": false}),
        json!({"channel": 1, "online": "false"}),
        json!({"channel": 1, "online": false, "extra": true}),
    ] {
        assert!(matches!(
            instance.action(TOGGLE_CHANNEL_STATUS, params).await,
            Err(DriverError::Invalid(_))
        ));
    }
    assert_eq!(
        instance.snapshot().await.details["channel_online"],
        json!([true])
    );
    let params = json!({"channel": 1, "online": false});
    assert_eq!(
        instance
            .action(TOGGLE_CHANNEL_STATUS, params.clone())
            .await
            .unwrap(),
        params
    );
    assert_eq!(
        instance.snapshot().await.details["channel_online"],
        json!([false])
    );
    let addr = url
        .strip_prefix("rtsp://")
        .unwrap()
        .strip_suffix("/live")
        .unwrap();
    let mut stream = BufReader::new(TcpStream::connect(addr).await.unwrap());
    for target in [&*url, "/live/ch1/?alias=1"] {
        send(&mut stream, "DESCRIBE", target, 1, "").await;
        assert!(text(&mut stream).await.0.starts_with("RTSP/1.0 503"));
    }
    instance.stop().await.unwrap();

    let (restarted, _) = start().await;
    assert_eq!(
        restarted.snapshot().await.details["channel_online"],
        json!([true])
    );
    restarted.stop().await.unwrap();
}

async fn setup(addr: &str, track: &str) -> (BufReader<TcpStream>, String) {
    let mut stream = BufReader::new(TcpStream::connect(addr).await.unwrap());
    send(&mut stream, "SETUP", track, 1, TCP_TRANSPORT).await;
    let (headers, _) = text(&mut stream).await;
    assert!(headers.starts_with("RTSP/1.0 200 OK"), "{headers}");
    let session = headers
        .lines()
        .find_map(|line| line.strip_prefix("Session: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    (stream, format!("Session: {session}\r\n"))
}

async fn expect_rtp(stream: &mut BufReader<TcpStream>) {
    timeout(Duration::from_secs(2), async {
        loop {
            match read_reply(stream).await.unwrap() {
                Reply::Binary(0, _) => break,
                Reply::Binary(1, _) => (),
                _ => panic!("expected interleaved RTP"),
            }
        }
    })
    .await
    .unwrap();
}

async fn play(stream: &mut BufReader<TcpStream>, target: &str, session: &str) {
    send(stream, "PLAY", target, 2, session).await;
    let (headers, _) = text(stream).await;
    assert!(headers.starts_with("RTSP/1.0 200 OK"), "{headers}");
    expect_rtp(stream).await;
}

#[tokio::test]
async fn onvif_channel_offline_disconnects_only_targeted_live_streams() {
    let instance = start_driver("onvif", json!({"channels": 2})).await;
    let details = instance.snapshot().await.details;
    assert_eq!(details["channel_online"], json!([true, true]));
    let ch2_url = details["stream_urls"][1].as_str().unwrap();
    let addr = ch2_url
        .strip_prefix("rtsp://")
        .unwrap()
        .strip_suffix("/live/ch2")
        .unwrap();
    assert_eq!(
        details["stream_urls"],
        json!([format!("rtsp://{addr}/live/ch1"), ch2_url])
    );

    let (mut ch1, ch1_session) = setup(addr, "/live/trackID=0").await;
    play(&mut ch1, "/live/ch1", &ch1_session).await;
    let ch2_track = format!("{ch2_url}/trackID=0");
    let (mut ch2, ch2_session) = setup(addr, &ch2_track).await;
    play(&mut ch2, ch2_url, &ch2_session).await;
    let (mut pending_ch2, pending_session) = setup(addr, &ch2_track).await;
    let replay_track = "/replay/ch2?from=0/trackID=0";
    let (mut replay, replay_session) = setup(addr, replay_track).await;
    play(&mut replay, "/replay/ch2?from=0", &replay_session).await;

    instance
        .action(
            TOGGLE_CHANNEL_STATUS,
            json!({"channel": 2, "online": false}),
        )
        .await
        .unwrap();
    let offline = instance.snapshot().await.details;
    assert_eq!(offline["channel_online"], json!([true, false]));
    assert_eq!(offline["stream_urls"], details["stream_urls"]);
    assert_eq!(offline["active_streams"], 2);
    timeout(Duration::from_secs(2), async {
        loop {
            match read_reply(&mut ch2).await {
                Ok(Reply::Binary(..)) => (),
                Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => break,
                _ => panic!("expected channel 2 to disconnect"),
            }
        }
    })
    .await
    .unwrap();

    send(&mut pending_ch2, "PLAY", ch2_url, 2, &pending_session).await;
    assert!(text(&mut pending_ch2).await.0.starts_with("RTSP/1.0 503"));
    let mut newcomer = BufReader::new(TcpStream::connect(addr).await.unwrap());
    send(&mut newcomer, "SETUP", &ch2_track, 1, TCP_TRANSPORT).await;
    assert!(text(&mut newcomer).await.0.starts_with("RTSP/1.0 503"));

    send(&mut ch1, "GET_PARAMETER", "/live", 3, &ch1_session).await;
    assert!(text(&mut ch1).await.0.starts_with("RTSP/1.0 200 OK"));
    expect_rtp(&mut ch1).await;
    send(
        &mut replay,
        "GET_PARAMETER",
        "/replay/ch2",
        3,
        &replay_session,
    )
    .await;
    assert!(text(&mut replay).await.0.starts_with("RTSP/1.0 200 OK"));
    expect_rtp(&mut replay).await;
    let (mut new_replay, new_replay_session) = setup(addr, replay_track).await;
    play(&mut new_replay, "/replay/ch2?from=0", &new_replay_session).await;

    instance
        .action(TOGGLE_CHANNEL_STATUS, json!({"channel": 2, "online": true}))
        .await
        .unwrap();
    assert_eq!(
        instance.snapshot().await.details["channel_online"],
        json!([true, true])
    );
    let (mut ch2_again, session) = setup(addr, &ch2_track).await;
    play(&mut ch2_again, ch2_url, &session).await;
    instance.stop().await.unwrap();
}

#[tokio::test]
#[ignore = "requires ffmpeg on PATH for a development-time client check"]
async fn ffmpeg_decodes_rtsp_across_sample_loop() {
    let (instance, url) = start().await;
    let result = tokio::task::spawn_blocking(move || {
        std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-xerror",
                "-rtsp_transport",
                "tcp",
                "-timeout",
                "4000000",
                "-i",
                &url,
                "-map",
                "0:v:0",
                "-frames:v",
                "22",
                "-f",
                "framemd5",
                "-",
            ])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    instance.stop().await.unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let hashes = String::from_utf8(result.stdout).unwrap();
    let checksums: Vec<_> = hashes
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.rsplit_once(',').unwrap().1.trim())
        .collect();
    assert_eq!(checksums.len(), 22);
    assert_eq!(checksums[..2], checksums[20..]);
}

#[tokio::test]
async fn rtsp_supports_udp_dual_track_audio_digest_auth_and_substream() {
    let instance = start_driver(
        "rtsp",
        json!({
            "port": 0,
            "channels": 2,
            "audio_mode": "force_pcma",
            "auth_mode": "digest",
            "username": "cam",
            "password": "secret",
            "sub_fps": 10,
            "sub_bitrate_kbps": 256
        }),
    )
    .await;
    let details = instance.snapshot().await.details;
    assert_eq!(details["codec"], "H264+PCMA");
    assert_eq!(details["has_audio"], true);
    let url = details["stream_urls"][0].as_str().unwrap().to_owned();
    let sub_url = details["sub_stream_urls"][0].as_str().unwrap().to_owned();
    let addr = url
        .strip_prefix("rtsp://")
        .unwrap()
        .split_once('/')
        .unwrap()
        .0;

    let mut stream = BufReader::new(TcpStream::connect(addr).await.unwrap());
    // Unauthenticated DESCRIBE must return 401 with Digest challenge
    send(&mut stream, "DESCRIBE", &sub_url, 1, "").await;
    let (unauth, _) = text(&mut stream).await;
    assert!(unauth.starts_with("RTSP/1.0 401"), "{unauth}");
    let nonce = unauth
        .lines()
        .find_map(|l| l.strip_prefix("WWW-Authenticate: "))
        .and_then(|v| v.split("nonce=\"").nth(1))
        .and_then(|v| v.split('"').next())
        .unwrap()
        .to_owned();

    let digest_hdr = |method: &str, uri: &str| {
        use md5::{Digest, Md5};
        let ha1 = format!("{:x}", Md5::digest(b"cam:VideoSim:secret"));
        let ha2 = format!("{:x}", Md5::digest(format!("{method}:{uri}").as_bytes()));
        let resp = format!(
            "{:x}",
            Md5::digest(format!("{ha1}:{nonce}:{ha2}").as_bytes())
        );
        format!(
            "Authorization: Digest username=\"cam\", realm=\"VideoSim\", nonce=\"{nonce}\", uri=\"{uri}\", response=\"{resp}\"\r\n"
        )
    };

    // Authenticated DESCRIBE advertises both video trackID=0 and PCMA audio trackID=1
    send(
        &mut stream,
        "DESCRIBE",
        &sub_url,
        2,
        &digest_hdr("DESCRIBE", &sub_url),
    )
    .await;
    let (hdr, sdp) = text(&mut stream).await;
    assert!(hdr.starts_with("RTSP/1.0 200 OK"), "{hdr}");
    assert!(sdp.contains("m=video 0 RTP/AVP 96"), "{sdp}");
    assert!(sdp.contains("m=audio 0 RTP/AVP 8"), "{sdp}");
    assert!(sdp.contains("PCMA/8000"), "{sdp}");
    assert!(sdp.contains("trackID=1"), "{sdp}");

    // SETUP video track over UDP unicast
    let video_udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let video_rtcp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let v_rtp_port = video_udp.local_addr().unwrap().port();
    let v_rtcp_port = video_rtcp.local_addr().unwrap().port();
    let v_track = format!("{sub_url}/trackID=0");
    send(
        &mut stream,
        "SETUP",
        &v_track,
        3,
        &format!(
            "{}Transport: RTP/AVP;unicast;client_port={v_rtp_port}-{v_rtcp_port}\r\n",
            digest_hdr("SETUP", &v_track)
        ),
    )
    .await;
    let (v_resp, _) = text(&mut stream).await;
    assert!(v_resp.starts_with("RTSP/1.0 200 OK"), "{v_resp}");
    assert!(v_resp.contains("server_port="), "{v_resp}");
    let session = v_resp
        .lines()
        .find_map(|line| line.strip_prefix("Session: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    // SETUP audio track over UDP unicast on the same Session
    let audio_udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let audio_rtcp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let a_rtp_port = audio_udp.local_addr().unwrap().port();
    let a_rtcp_port = audio_rtcp.local_addr().unwrap().port();
    let a_track = format!("{sub_url}/trackID=1");
    send(
        &mut stream,
        "SETUP",
        &a_track,
        4,
        &format!(
            "{}Session: {session}\r\nTransport: RTP/AVP;unicast;client_port={a_rtp_port}-{a_rtcp_port}\r\n",
            digest_hdr("SETUP", &a_track)
        ),
    )
    .await;
    let (a_resp, _) = text(&mut stream).await;
    assert!(a_resp.starts_with("RTSP/1.0 200 OK"), "{a_resp}");

    // PLAY and receive real UDP video (PT=96) and audio (PT=8) RTP packets
    send(
        &mut stream,
        "PLAY",
        &sub_url,
        5,
        &format!("{}Session: {session}\r\n", digest_hdr("PLAY", &sub_url)),
    )
    .await;
    let (play_resp, _) = text(&mut stream).await;
    assert!(play_resp.starts_with("RTSP/1.0 200 OK"), "{play_resp}");

    let mut vbuf = [0u8; 2048];
    let n_v = timeout(Duration::from_secs(2), video_udp.recv(&mut vbuf))
        .await
        .unwrap()
        .unwrap();
    assert!(n_v > 12);
    assert_eq!(vbuf[1] & 0x7f, 96);

    let mut abuf = [0u8; 2048];
    let n_a = timeout(Duration::from_secs(2), audio_udp.recv(&mut abuf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n_a, 12 + 160);
    assert_eq!(abuf[1] & 0x7f, 8);

    // Verify fault injection action
    let fault_out = instance
        .action(
            "set_fault_profile",
            json!({ "enabled": true, "packet_loss_pct": 10.0, "delay_ms": 5 }),
        )
        .await
        .unwrap();
    assert_eq!(fault_out["enabled"], true);
    assert_eq!(instance.snapshot().await.details["fault_active"], true);

    instance.stop().await.unwrap();
}

#[tokio::test]
async fn rtsp_dual_track_tcp_interleaved_allocates_distinct_channels_and_supports_star_keepalive() {
    let instance = start_driver(
        "rtsp",
        json!({
            "port": 0,
            "audio_mode": "force_pcma"
        }),
    )
    .await;
    let url = instance.snapshot().await.details["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let addr = url
        .strip_prefix("rtsp://")
        .unwrap()
        .strip_suffix("/live")
        .unwrap();
    let mut stream = BufReader::new(TcpStream::connect(addr).await.unwrap());

    // SETUP video with omitted interleaved -> expects 0-1.
    // Also tests UDP invalid alternative falling back to valid TCP alternative.
    let v_track = format!("{url}/trackID=0");
    send(
        &mut stream,
        "SETUP",
        &v_track,
        1,
        "Transport: RTP/AVP;unicast;client_port=65535,RTP/AVP/TCP;unicast\r\n",
    )
    .await;
    let (v_resp, _) = text(&mut stream).await;
    assert!(v_resp.starts_with("RTSP/1.0 200 OK"), "{v_resp}");
    assert!(v_resp.contains("interleaved=0-1"), "{v_resp}");
    let session = v_resp
        .lines()
        .find_map(|l| l.strip_prefix("Session: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let session_hdr = format!("Session: {session}\r\n");

    // SETUP audio with colliding interleaved=0-1 -> must return 461.
    let a_track = format!("{url}/trackID=1");
    send(
        &mut stream,
        "SETUP",
        &a_track,
        2,
        &format!("{session_hdr}Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n"),
    )
    .await;
    let (conflict_resp, _) = text(&mut stream).await;
    assert!(conflict_resp.starts_with("RTSP/1.0 461"), "{conflict_resp}");

    // SETUP audio with omitted interleaved -> expects non-colliding 2-3.
    send(
        &mut stream,
        "SETUP",
        &a_track,
        3,
        &format!("{session_hdr}Transport: RTP/AVP/TCP;unicast\r\n"),
    )
    .await;
    let (a_resp, _) = text(&mut stream).await;
    assert!(a_resp.starts_with("RTSP/1.0 200 OK"), "{a_resp}");
    assert!(a_resp.contains("interleaved=2-3"), "{a_resp}");

    // GET_PARAMETER * with valid Session must return 200 OK.
    send(&mut stream, "GET_PARAMETER", "*", 4, &session_hdr).await;
    let (gp_resp, _) = text(&mut stream).await;
    assert!(gp_resp.starts_with("RTSP/1.0 200 OK"), "{gp_resp}");

    // PLAY and verify video on channel 0 (PT 96) and PCMA audio on channel 2 (PT 8).
    send(&mut stream, "PLAY", &url, 5, &session_hdr).await;
    let (play_resp, _) = text(&mut stream).await;
    assert!(play_resp.starts_with("RTSP/1.0 200 OK"), "{play_resp}");

    timeout(Duration::from_secs(2), async {
        let mut saw_video = false;
        let mut saw_pcma = false;
        while !saw_video || !saw_pcma {
            if let Reply::Binary(ch, pkt) = read_reply(&mut stream).await.unwrap() {
                let pt = pkt[1] & 0x7f;
                if ch == 0 && pt == 96 {
                    saw_video = true;
                } else if ch == 2 && pt == 8 {
                    saw_pcma = true;
                }
            }
        }
    })
    .await
    .unwrap();

    // Hot-swap audio_mode to force_aac and verify audio payload type updates to PT 97.
    instance
        .action(
            "switch_media",
            json!({ "channel": 1, "audio_mode": "force_aac" }),
        )
        .await
        .unwrap();

    timeout(Duration::from_secs(2), async {
        loop {
            if let Reply::Binary(ch, pkt) = read_reply(&mut stream).await.unwrap()
                && ch == 2
                && (pkt[1] & 0x7f) == 97
            {
                break;
            }
        }
    })
    .await
    .unwrap();

    let snap = instance.snapshot().await.details;
    assert_eq!(snap["streams"][0]["has_audio"], true);
    assert_eq!(snap["streams"][0]["codec"], "H264+AAC");

    // Hot-swap audio_mode to disabled and verify live_stats reflects has_audio = false.
    instance
        .action(
            "switch_media",
            json!({ "channel": 1, "audio_mode": "disabled" }),
        )
        .await
        .unwrap();
    timeout(Duration::from_secs(2), async {
        loop {
            let _ = read_reply(&mut stream).await.unwrap();
            let s = instance.snapshot().await.details;
            if s["streams"][0]["has_audio"] == false {
                assert_eq!(s["streams"][0]["codec"], "H264");
                break;
            }
        }
    })
    .await
    .unwrap();

    instance.stop().await.unwrap();
}
