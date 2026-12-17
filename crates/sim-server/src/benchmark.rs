use sim_db::Repository;
use sim_engine::Engine;
use sim_sdk::{CreateDevice, DriverRegistry, TemplateDriver};
use std::{sync::Arc, time::Instant};

/// Measures the local SDK action path (including the SQLite lookup), never network traffic.
pub async fn run() -> anyhow::Result<()> {
    const ROUNDS: usize = 200;
    let mut registry = DriverRegistry::default();
    registry.register(Arc::new(TemplateDriver))?;
    let engine = Engine::new(registry, Repository::in_memory().await?);
    let device = engine
        .create(CreateDevice {
            driver: "custom_sdk".into(),
            name: "Local benchmark".into(),
            config: serde_json::json!({}),
        })
        .await?;
    engine.start(&device.id).await?;
    for _ in 0..10 {
        engine
            .action(&device.id, "ping", serde_json::json!({}))
            .await?;
    }
    let begin = Instant::now();
    let mut times = [0; ROUNDS];
    for elapsed in &mut times {
        let start = Instant::now();
        engine
            .action(&device.id, "ping", serde_json::json!({}))
            .await?;
        *elapsed = start.elapsed().as_micros() as u64;
    }
    let total_ms = begin.elapsed().as_secs_f64() * 1000.0;
    engine.stop(&device.id).await?;
    times.sort_unstable();
    let percentile = |p: usize| times[(p * ROUNDS).div_ceil(100) - 1];
    println!(
        "{}",
        serde_json::json!({
            "mode":"local_sdk_ping", "actions":ROUNDS, "duration_ms":total_ms,
            "p50_us":percentile(50), "p95_us":percentile(95), "p99_us":percentile(99),
        })
    );
    Ok(())
}
