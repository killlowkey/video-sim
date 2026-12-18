use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use serde_json::json;
use sim_proto::drivers;
use sim_sdk::DeviceSpec;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

fn amf0_str(out: &mut Vec<u8>, s: &str) {
    out.push(0x02);
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn amf0_num(out: &mut Vec<u8>, n: f64) {
    out.push(0x00);
    out.extend_from_slice(&n.to_be_bytes());
}

async fn write_chunk(
    stream: &mut TcpStream,
    csid: u8,
    msg_type: u8,
    stream_id: u32,
    payload: &[u8],
) {
    let mut hdr = Vec::with_capacity(12 + payload.len());
    hdr.push(csid & 0x3f);
    hdr.extend_from_slice(&[0, 0, 0]); // ts
    hdr.extend_from_slice(&(payload.len() as u32).to_be_bytes()[1..4]);
    hdr.push(msg_type);
    hdr.extend_from_slice(&stream_id.to_le_bytes());
    hdr.extend_from_slice(payload);
    stream.write_all(&hdr).await.unwrap();
}

async fn read_one_rtmp_message(
    stream: &mut TcpStream,
    in_chunk_size: &mut usize,
) -> std::io::Result<(u8, Vec<u8>)> {
    let mut streams: std::collections::HashMap<u32, (usize, u8, Vec<u8>)> =
        std::collections::HashMap::new();
    loop {
        let mut b0 = [0u8; 1];
        stream.read_exact(&mut b0).await?;
        let fmt = b0[0] >> 6;
        let csid = u32::from(b0[0] & 0x3f);
        let entry = streams.entry(csid).or_insert((0, 0, Vec::new()));
        match fmt {
            0 => {
                let mut hdr = [0u8; 11];
                stream.read_exact(&mut hdr).await?;
                entry.0 = u32::from_be_bytes([0, hdr[3], hdr[4], hdr[5]]) as usize;
                entry.1 = hdr[6];
                entry.2.clear();
            }
            1 => {
                let mut hdr = [0u8; 7];
                stream.read_exact(&mut hdr).await?;
                entry.0 = u32::from_be_bytes([0, hdr[3], hdr[4], hdr[5]]) as usize;
                entry.1 = hdr[6];
                entry.2.clear();
            }
            2 => {
                let mut hdr = [0u8; 3];
                stream.read_exact(&mut hdr).await?;
            }
            _ => {}
        }
        let rem = entry.0.saturating_sub(entry.2.len());
        let to_read = rem.min(*in_chunk_size);
        let start = entry.2.len();
        entry.2.resize(start + to_read, 0);
        stream.read_exact(&mut entry.2[start..]).await?;
        if entry.2.len() >= entry.0 {
            let msg_type = entry.1;
            let payload = std::mem::take(&mut entry.2);
            if msg_type == 1 && payload.len() >= 4 {
                *in_chunk_size = u32::from_be_bytes(payload[0..4].try_into().unwrap()) as usize;
                continue;
            }
            return Ok((msg_type, payload));
        }
    }
}

async fn run_mock_rtmp_session(
    mut stream: TcpStream,
    video_tags: Arc<AtomicUsize>,
    audio_tags: Arc<AtomicUsize>,
) {
    // Handshake: read C0+C1, reply S0+S1+S2, read C2
    let mut c0c1 = vec![0u8; 1537];
    if stream.read_exact(&mut c0c1).await.is_err() {
        return;
    }
    assert_eq!(c0c1[0], 0x03);
    let mut s0s1s2 = vec![0u8; 1 + 1536 + 1536];
    s0s1s2[0] = 0x03;
    s0s1s2[1537..].copy_from_slice(&c0c1[1..]);
    if stream.write_all(&s0s1s2).await.is_err() {
        return;
    }
    let mut c2 = vec![0u8; 1536];
    if stream.read_exact(&mut c2).await.is_err() {
        return;
    }

    let mut chunk_size = 128usize;
    while let Ok((msg_type, payload)) = read_one_rtmp_message(&mut stream, &mut chunk_size).await {
        match msg_type {
            20 => {
                let text = String::from_utf8_lossy(&payload);
                if text.starts_with("\x02\x00\x07connect") {
                    let mut resp = Vec::new();
                    amf0_str(&mut resp, "_result");
                    amf0_num(&mut resp, 1.0);
                    resp.push(0x05);
                    resp.push(0x05);
                    write_chunk(&mut stream, 3, 20, 0, &resp).await;
                } else if text.starts_with("\x02\x00\x0ccreateStream") {
                    let mut resp = Vec::new();
                    amf0_str(&mut resp, "_result");
                    amf0_num(&mut resp, 4.0);
                    resp.push(0x05);
                    amf0_num(&mut resp, 1.0);
                    write_chunk(&mut stream, 3, 20, 0, &resp).await;
                } else if text.starts_with("\x02\x00\x07publish") {
                    let mut resp = Vec::new();
                    amf0_str(&mut resp, "onStatus");
                    amf0_num(&mut resp, 0.0);
                    resp.push(0x05);
                    resp.push(0x03);
                    resp.extend_from_slice(&4u16.to_be_bytes());
                    resp.extend_from_slice(b"code");
                    amf0_str(&mut resp, "NetStream.Publish.Start");
                    resp.extend_from_slice(&[0x00, 0x00, 0x09]);
                    write_chunk(&mut stream, 5, 20, 1, &resp).await;
                }
            }
            9 => {
                video_tags.fetch_add(1, Ordering::Relaxed);
            }
            8 => {
                audio_tags.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn rtmp_driver_publishes_dual_track_and_reconnects_after_drop() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let video_tags = Arc::new(AtomicUsize::new(0));
    let audio_tags = Arc::new(AtomicUsize::new(0));
    let connections = Arc::new(AtomicUsize::new(0));

    let v_clone = Arc::clone(&video_tags);
    let a_clone = Arc::clone(&audio_tags);
    let c_clone = Arc::clone(&connections);
    let server_task = tokio::spawn(async move {
        // Accept first connection, receive a few frames, drop it to test auto-reconnect, then accept second.
        let (stream1, _) = listener.accept().await.unwrap();
        c_clone.fetch_add(1, Ordering::Relaxed);
        let h1 = tokio::spawn(run_mock_rtmp_session(
            stream1,
            Arc::clone(&v_clone),
            Arc::clone(&a_clone),
        ));
        timeout(Duration::from_secs(3), async {
            while v_clone.load(Ordering::Relaxed) < 3 || a_clone.load(Ordering::Relaxed) < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        h1.abort();

        // Second connection after reconnect
        let (stream2, _) = listener.accept().await.unwrap();
        c_clone.fetch_add(1, Ordering::Relaxed);
        run_mock_rtmp_session(stream2, v_clone, a_clone).await;
    });

    let driver = drivers()
        .into_iter()
        .find(|d| d.descriptor().id == "rtmp")
        .unwrap();
    let instance = driver
        .start(DeviceSpec {
            id: "rtmp-test".into(),
            name: "RTMP Cam".into(),
            driver: "rtmp".into(),
            config: json!({
                "target_url": format!("rtmp://127.0.0.1:{port}/live/cam01"),
                "channels": 1,
                "audio_mode": "force_aac",
                "reconnect_interval_ms": 500
            }),
        })
        .await
        .unwrap();

    timeout(Duration::from_secs(6), async {
        while connections.load(Ordering::Relaxed) < 2 {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        while video_tags.load(Ordering::Relaxed) < 6 {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();

    let snap = instance.snapshot().await;
    assert_eq!(snap.status, "running");
    assert_eq!(snap.details["codec"], "H264+AAC");
    assert_eq!(snap.details["active_streams"], 1);
    assert!(snap.details["reconnects"].as_u64().unwrap() >= 1);

    instance.stop().await.unwrap();
    server_task.abort();
}
