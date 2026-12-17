//! Initial video simulator drivers. Neither exposes a runtime media URL input.
//!
//! `rtsp`: binds `127.0.0.1`, with optional device config `port` (default `0`
//! for an ephemeral port). Read the `/live` URL from snapshot `details.url`.
//! It serves the embedded H.264 sample over RTSP/1.0 interleaved TCP only.
//!
//! `gb28181`: configure a 20-digit `device_id`, also used as the sole channel ID.
//! Set `VIDEOSIM_GB_UPSTREAM` to the approved SIP peer's literal IPv4:port and
//! `VIDEOSIM_GB_PLATFORM_ID` to its 20-digit ID. `VIDEOSIM_GB_DOMAIN` defaults to
//! the first ten digits of the platform ID; `VIDEOSIM_GB_PASSWORD` is needed for
//! Digest authentication. SIP uses IPv4 UDP; RTP/PS uses only the configured
//! upstream IP and a negotiated UDP port >= 1024. An ACK starts a live session;
//! BYE or a 15-minute session cap ends it. Registration is asynchronous.
//!
//! This subset excludes recorded GB playback, audio, ONVIF, and other transports.

mod gb28181;
mod rtsp;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use sim_sdk::{DriverError, ProtocolDriver};
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// Built-in driver implementations. Registration of a driver does not start it.
pub fn drivers() -> Vec<Arc<dyn ProtocolDriver>> {
    vec![Arc::new(rtsp::RtspDriver), Arc::new(gb28181::GbDriver)]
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
    fn bundled_drivers_refuse_per_device_destinations() {
        let drivers = drivers();
        assert_eq!(
            drivers
                .iter()
                .map(|d| d.descriptor().id)
                .collect::<Vec<_>>(),
            ["rtsp", "gb28181"]
        );
        assert!(drivers[0].validate(&json!({"port": 0})).is_ok());
        assert!(
            drivers[1]
                .validate(&json!({"device_id": "34020000001320000002"}))
                .is_ok()
        );
        for field in ["bind", "url", "upstream", "destination"] {
            assert!(drivers[0].validate(&json!({field: "127.0.0.1"})).is_err());
            assert!(
                drivers[1]
                    .validate(&json!({"device_id": "34020000001320000002", field: "127.0.0.1"}))
                    .is_err()
            );
        }
    }
}
