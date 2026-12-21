use super::Simulator;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use sim_sdk::{
    DeviceWithState, FaultActionInput, MediaFileInfo, SwitchMediaInput, extract_device_streams,
};
use std::collections::BTreeMap;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DriverInput {
    pub driver: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchDevices {
    /// Case-insensitive substring of the name, ID or driver. Never searches configuration.
    q: Option<String>,
    driver: Option<String>,
    /// Exact runtime status, e.g. running, starting or stopped.
    status: Option<String>,
    /// One-based, default 1.
    page: Option<usize>,
    /// Default 20, maximum 200.
    page_size: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListChannels {
    /// Limit to one device ID. Omit to inspect all devices reporting channel status.
    id: Option<String>,
    driver: Option<String>,
    /// Filter by the channel's configured online flag.
    online: Option<bool>,
    /// True for channels with at least one active stream, including playback.
    streaming: Option<bool>,
    /// One-based, default 1.
    page: Option<usize>,
    /// Default 20, maximum 200.
    page_size: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchChannelStatus {
    pub id: String,
    /// Non-empty, distinct one-based channel numbers from list_channels.
    pub channels: Vec<u16>,
    pub online: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListStreams {
    /// One-based channel number from list_channels.
    channel: Option<u16>,
    /// Limit to one device ID.
    id: Option<String>,
    driver: Option<String>,
    /// One-based, default 1.
    page: Option<usize>,
    /// Default 20, maximum 200.
    page_size: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct StopStream {
    /// device_id from list_streams.
    pub id: String,
    /// Exact call_id from the same stream.
    pub call_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ChannelStatus {
    pub id: String,
    /// Channel number, starting at 1.
    pub channel: u16,
    pub online: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SwitchMedia {
    pub id: String,
    /// Omit channel to change all channels. media_file must be an ID from list_media.
    pub params: SwitchMediaInput,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SetFaultProfile {
    pub id: String,
    /// Partial update. Set enabled to false to disable injection.
    pub params: FaultActionInput,
}

fn paginate<T>(
    items: &[T],
    page: Option<usize>,
    page_size: Option<usize>,
    render: impl Fn(&T) -> Value,
) -> Value {
    let size = page_size.unwrap_or(20).clamp(1, 200);
    let pages = items.len().div_ceil(size).max(1);
    let page = page.unwrap_or(1).clamp(1, pages);
    let rows: Vec<_> = items
        .iter()
        .skip((page - 1) * size)
        .take(size)
        .map(render)
        .collect();
    json!({"items":rows, "total":items.len(), "page":page, "page_size":size, "total_pages":pages})
}

impl SearchDevices {
    pub fn select(self, mut devices: Vec<DeviceWithState>) -> Value {
        // Do not use the REST full-config text search: matches could disclose redacted credentials.
        let term = self.q.unwrap_or_default().trim().to_lowercase();
        devices.retain(|d| {
            self.driver.as_ref().is_none_or(|v| d.driver == *v)
                && self
                    .status
                    .as_ref()
                    .is_none_or(|v| d.state.status.eq_ignore_ascii_case(v))
                && (term.is_empty()
                    || [&d.name, &d.id, &d.driver]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&term)))
        });
        paginate(&devices, self.page, self.page_size, |d| {
            json!({
                "id":d.id, "name":d.name, "driver":d.driver, "status":d.state.status,
                "active_streams":extract_device_streams(d).len(),
            })
        })
    }
}

impl Simulator {
    pub(super) fn media_catalog(&self) -> Vec<MediaFileInfo> {
        self.media
            .list()
            .into_iter()
            .map(MediaFileInfo::from)
            .collect()
    }

    pub(super) async fn overview(&self) -> Result<Value, sim_engine::Error> {
        let devices = self.engine.list_all_with_state().await?;
        let mut drivers = BTreeMap::new();
        let mut statuses = BTreeMap::new();
        let mut active = 0usize;
        let mut bitrate = 0u64;
        for d in &devices {
            *drivers.entry(&d.driver).or_insert(0usize) += 1;
            *statuses.entry(&d.state.status).or_insert(0usize) += 1;
            for stream in extract_device_streams(d) {
                active += 1;
                bitrate += u64::from(stream.bitrate_kbps);
            }
        }
        Ok(json!({
            "total":devices.len(), "counts_by_driver":drivers, "counts_by_status":statuses,
            "active_streams":active, "total_bitrate_kbps":bitrate, "media_count":self.media.list().len(),
        }))
    }

    async fn select_devices(
        &self,
        id: Option<String>,
        driver: Option<String>,
    ) -> Result<Vec<DeviceWithState>, sim_engine::Error> {
        let mut devices = match id {
            Some(id) => vec![self.engine.get_with_state(&id).await?],
            None => self.engine.list_all_with_state().await?,
        };
        if let Some(driver) = driver {
            devices.retain(|d| d.driver == driver);
        }
        Ok(devices)
    }

    pub(super) async fn channels(&self, input: ListChannels) -> Result<Value, sim_engine::Error> {
        let devices = self.select_devices(input.id, input.driver).await?;
        let mut rows = Vec::new();
        for d in &devices {
            let details = &d.state.details;
            let Some(states) = details["channel_online"].as_array() else {
                continue;
            };
            let mut counts = vec![0usize; states.len()];
            for stream in extract_device_streams(d) {
                if let Some(channel) = stream.channel
                    && let Some(count) = counts.get_mut(usize::from(channel) - 1)
                {
                    *count += 1;
                }
            }
            for (index, (state, active)) in states.iter().zip(counts).enumerate() {
                let Some(online) = state.as_bool() else {
                    continue;
                };
                if input.online.is_some_and(|v| v != online)
                    || input.streaming.is_some_and(|v| v != (active > 0))
                {
                    continue;
                }
                rows.push((d, index, online, active));
            }
        }
        Ok(paginate(
            &rows,
            input.page,
            input.page_size,
            |&(d, index, online, active)| {
                // Never include stream URLs or destinations, which may hold publishing keys.
                json!({
                    "device_id":d.id, "device_name":d.name, "driver":d.driver,
                    "channel":index + 1, "channel_id":d.state.details["channel_ids"][index].as_str(),
                    "online":online, "active_streams":active,
                })
            },
        ))
    }

    pub(super) async fn streams(&self, input: ListStreams) -> Result<Value, sim_engine::Error> {
        if input.channel == Some(0) {
            return Err(sim_sdk::DriverError::Invalid("通道编号从 1 开始".into()).into());
        }
        let devices = self.select_devices(input.id, input.driver).await?;
        let mut streams: Vec<_> = devices
            .iter()
            .flat_map(extract_device_streams)
            .filter(|s| input.channel.is_none() || s.channel == input.channel)
            .collect();
        streams.sort_by_key(|s| std::cmp::Reverse(s.started_at_ms));
        Ok(paginate(&streams, input.page, input.page_size, |s| {
            // Destinations can contain RTMP stream keys. Return identifiers and counters only.
            json!({
                "device_id":s.device_id, "device_name":s.device_name, "driver":s.driver,
                "call_id":s.call_id, "channel":s.channel, "channel_id":s.channel_id, "stream_type":s.stream_type,
                "protocol":s.protocol, "codec":s.codec, "media_file":s.media_file, "fps":s.fps,
                "bitrate_kbps":s.bitrate_kbps, "frames_sent":s.frames_sent, "bytes_sent":s.bytes_sent,
                "started_at_ms":s.started_at_ms, "paused":s.paused, "fault_active":s.fault_active,
            })
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, MediaLibrary, Parameters};
    use sim_db::Repository;
    use sim_sdk::{CreateDevice, DriverRegistry};
    use std::{sync::Arc, time::Duration};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpStream;

    async fn play(url: &str) -> anyhow::Result<BufReader<TcpStream>> {
        let addr = url
            .strip_prefix("rtsp://")
            .unwrap()
            .split('/')
            .next()
            .unwrap();
        let mut socket = BufReader::new(TcpStream::connect(addr).await?);
        let mut session = String::new();
        for seq in 1..=2 {
            let request = if seq == 1 {
                format!(
                    "SETUP {url}/trackID=0 RTSP/1.0\r\nCSeq: 1\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n"
                )
            } else {
                format!("PLAY {url} RTSP/1.0\r\nCSeq: 2\r\nSession: {session}\r\n\r\n")
            };
            socket.write_all(request.as_bytes()).await?;
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(socket.read_line(&mut headers).await?, 0);
            }
            assert!(headers.starts_with("RTSP/1.0 200"), "{headers}");
            if seq == 1 {
                let line = headers
                    .lines()
                    .find_map(|s| s.strip_prefix("Session: "))
                    .unwrap();
                session = line.split(';').next().unwrap().to_owned();
            }
        }
        assert_eq!(socket.fill_buf().await?.first(), Some(&b'$'));
        Ok(socket)
    }

    #[tokio::test]
    async fn stop_one_of_two_rtsp_sessions_by_call_id() -> anyhow::Result<()> {
        let mut registry = DriverRegistry::default();
        for driver in sim_proto::drivers() {
            registry.register(driver)?;
        }
        let engine = Arc::new(Engine::new(registry, Repository::in_memory().await?));
        let sim = Simulator::new(engine.clone(), Arc::new(MediaLibrary::in_memory()));
        let device = engine
            .create(CreateDevice {
                name: "Live".into(),
                driver: "rtsp".into(),
                config: json!({"port":0,"channels":2}),
            })
            .await?;
        let state = engine.start(&device.id).await?;
        let urls = &state.details["stream_urls"];
        let _first =
            tokio::time::timeout(Duration::from_secs(5), play(urls[0].as_str().unwrap())).await??;
        let _second =
            tokio::time::timeout(Duration::from_secs(5), play(urls[1].as_str().unwrap())).await??;
        let channels = sim
            .channels(serde_json::from_value(json!({"streaming":true}))?)
            .await?;
        assert_eq!(channels["total"], 2);
        assert_eq!(channels["items"][1]["channel"], 2);
        assert_eq!(channels["items"][1]["active_streams"], 1);
        let filtered = sim
            .streams(serde_json::from_value(json!({"channel":2}))?)
            .await?;
        assert_eq!(filtered["total"], 1);
        assert_eq!(filtered["items"][0]["channel"], 2);
        let input = serde_json::from_value(json!({"id":device.id,"page_size":1}))?;
        let page = sim.streams(input).await?;
        assert_eq!(page["total"], 2);
        assert_eq!(page["total_pages"], 2);
        let stream = &page["items"][0];
        assert!(stream.get("destination").is_none());
        let stop = sim
            .stop_stream(Parameters(StopStream {
                id: stream["device_id"].as_str().unwrap().into(),
                call_id: stream["call_id"].as_str().unwrap().into(),
            }))
            .await;
        assert_eq!(stop.structured_content.unwrap()["data"]["stopped"], true);
        let remaining = sim.streams(serde_json::from_value(json!({}))?).await?;
        assert_eq!(remaining["total"], 1);
        assert_ne!(remaining["items"][0]["call_id"], stream["call_id"]);
        assert_eq!(sim.overview().await?["active_streams"], 1);
        let idle = sim
            .channels(serde_json::from_value(json!({"streaming":false}))?)
            .await?;
        assert_eq!(idle["total"], 1);
        assert_eq!(idle["items"][0]["channel"], stream["channel"]);
        engine.shutdown().await;
        Ok(())
    }
}
