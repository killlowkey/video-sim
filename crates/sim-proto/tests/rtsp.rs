use std::io;
use std::time::Duration;

use serde_json::json;
use sim_proto::drivers;
use sim_sdk::{DeviceInstance, DeviceSpec};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn start() -> (Box<dyn DeviceInstance>, String) {
    let driver = drivers()
        .into_iter()
        .find(|d| d.descriptor().id == "rtsp")
        .unwrap();
    let instance = driver
        .start(DeviceSpec {
            id: "test-rtsp".into(),
            name: "Loopback camera".into(),
            driver: "rtsp".into(),
            config: json!({"port": 0}),
        })
        .await
        .unwrap();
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
        "Transport: RTP/AVP;unicast;client_port=5000-5001\r\n",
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
