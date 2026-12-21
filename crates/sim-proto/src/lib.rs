//! Protocol simulator drivers: RTSP, GB/T 28181, ONVIF Profile S, and ItcNetTVSDK.

mod calendar;
mod channel_media;
mod event_images;
mod gb28181;
mod itc_events;
mod itc_nettv;
mod onvif;
mod ports;
mod rtmp;
mod rtsp;
mod uniview;

use std::future::Future;
use std::io;
use std::net::SocketAddrV4;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) fn bind_tcp_v4(addr: SocketAddrV4) -> io::Result<tokio::net::TcpListener> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(std::net::SocketAddr::V4(addr))?;
    socket.listen(128)
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn resolve_channel_online(count: usize, saved: Option<&[bool]>) -> Vec<bool> {
    let mut out = vec![true; count];
    if let Some(saved) = saved {
        for (dst, &src) in out.iter_mut().zip(saved.iter()) {
            *dst = src;
        }
    }
    out
}

use serde::de::DeserializeOwned;
use sim_media::MediaLibrary;
use sim_sdk::{DriverError, GbSettings, PlatformSettings, ProtocolDriver, TrafficMeter};
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

pub use gb28181::{gb_settings_from_env, validate_gb_settings};
pub use itc_events::{itc_sdk_event_catalog, itc_sdk_event_schema};
pub use uniview::{uniview_event_catalog, uniview_event_schema};

/// Built-in driver implementations with default in-memory context (used in unit tests).
pub fn drivers() -> Vec<Arc<dyn ProtocolDriver>> {
    drivers_with_context(
        Arc::new(RwLock::new(gb_settings_from_env())),
        Arc::new(RwLock::new(PlatformSettings::default())),
        Arc::new(MediaLibrary::in_memory()),
        Arc::new(TrafficMeter::default()),
    )
}

/// Built-in driver implementations wired to live global settings and the disk-backed media library.
pub fn drivers_with_context(
    gb_settings: Arc<RwLock<GbSettings>>,
    platform_settings: Arc<RwLock<PlatformSettings>>,
    media: Arc<MediaLibrary>,
    traffic: Arc<TrafficMeter>,
) -> Vec<Arc<dyn ProtocolDriver>> {
    vec![
        Arc::new(rtsp::RtspDriver {
            media: Arc::clone(&media),
            platform: Arc::clone(&platform_settings),
            traffic: Arc::clone(&traffic),
        }),
        Arc::new(gb28181::GbDriver {
            settings: gb_settings,
            platform: Arc::clone(&platform_settings),
            media: Arc::clone(&media),
            traffic: Arc::clone(&traffic),
        }),
        Arc::new(onvif::OnvifDriver {
            media: Arc::clone(&media),
            platform: Arc::clone(&platform_settings),
            traffic: Arc::clone(&traffic),
        }),
        Arc::new(itc_nettv::ItcNetTvDriver {
            media: Arc::clone(&media),
            platform: Arc::clone(&platform_settings),
            traffic: Arc::clone(&traffic),
        }),
        Arc::new(uniview::UniviewDriver {
            media: Arc::clone(&media),
            platform: Arc::clone(&platform_settings),
            traffic: Arc::clone(&traffic),
        }),
        Arc::new(rtmp::RtmpDriver {
            media,
            _platform: platform_settings,
            traffic,
        }),
    ]
}

fn config<T: DeserializeOwned>(value: &serde_json::Value) -> Result<T, DriverError> {
    serde_json::from_value(value.clone()).map_err(|error| DriverError::Invalid(error.to_string()))
}

fn runtime(error: impl std::fmt::Display) -> DriverError {
    DriverError::Runtime(error.to_string())
}

/// Owns cancellation and join, with a final abort on stop timeout or drop.
struct Worker(Mutex<WorkerState>);

struct WorkerState {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<Result<(), DriverError>>>,
}

impl Worker {
    fn spawn<F, Fut>(run: F) -> Self
    where
        F: FnOnce(oneshot::Receiver<()>) -> Fut,
        Fut: Future<Output = Result<(), DriverError>> + Send + 'static,
    {
        let (stop, canceled) = oneshot::channel();
        Self(Mutex::new(WorkerState {
            stop: Some(stop),
            task: Some(tokio::spawn(run(canceled))),
        }))
    }

    async fn stop(&self) -> Result<(), DriverError> {
        let mut worker = self.0.lock().await;
        if let Some(stop) = worker.stop.take() {
            let _ = stop.send(());
        }
        let Some(task) = worker.task.as_mut() else {
            return Ok(());
        };
        let result = match timeout(Duration::from_secs(3), &mut *task).await {
            Ok(result) => result.unwrap_or_else(|error| Err(runtime(error))),
            Err(_) => {
                task.abort();
                let _ = task.await;
                Err(runtime("protocol worker did not stop in time"))
            }
        };
        worker.task = None;
        result
    }

    async fn finished(&self) -> bool {
        self.0
            .lock()
            .await
            .task
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for WorkerState {
    fn drop(&mut self) {
        if let Some(task) = self.task.as_ref() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bundled_drivers_register_and_validate_configs() {
        let drivers = drivers();
        assert_eq!(
            drivers
                .iter()
                .map(|d| d.descriptor().id)
                .collect::<Vec<_>>(),
            ["rtsp", "gb28181", "onvif", "itc_nettv", "uniview", "rtmp"]
        );
        assert!(
            drivers[0]
                .validate(&json!({"port": 0, "fps": 15, "bitrate_kbps": 512}))
                .is_ok()
        );
        assert!(
            drivers[1]
                .validate(&json!({
                    "device_id": "34020000001320000002",
                    "channels": 4,
                    "transport": "tcp",
                    "upstream_host": "127.0.0.1",
                    "upstream_port": 5060,
                    "platform_id": "34020000002000000001"
                }))
                .is_ok()
        );
        assert!(
            drivers[2]
                .validate(&json!({
                    "port": 0,
                    "username": "admin",
                    "password": "secret",
                    "channels": 2
                }))
                .is_ok()
        );
        assert!(drivers[0].validate(&json!({"unknown_field": 1})).is_err());
        assert!(drivers[1].validate(&json!({"device_id": "123"})).is_err());
        assert!(drivers[2].validate(&json!({"channels": 99})).is_err());
    }
}
