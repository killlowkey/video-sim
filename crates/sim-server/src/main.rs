mod api;
mod assets;
mod benchmark;
#[cfg(test)]
mod tests;

use anyhow::{Context, ensure};
use axum::{
    Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use clap::{Parser, Subcommand};
use sim_db::Repository;
use sim_engine::Engine;
use sim_media::MediaLibrary;
use sim_sdk::{DriverRegistry, GbSettings, TemplateDriver};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    sync::{Arc, RwLock},
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(version, about = "VideoSim 模拟设备控制台")]
struct Cli {
    #[arg(long, env = "VIDEOSIM_HOST", default_value_t = Ipv4Addr::LOCALHOST)]
    host: Ipv4Addr,
    #[arg(short = 'p', long, env = "VIDEOSIM_PORT", default_value_t = 8080)]
    port: u16,
    #[arg(long, env = "VIDEOSIM_DB", default_value = "data/videosim.db")]
    db: PathBuf,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Connect a stdio MCP client to the running VideoSim service.
    Mcp {
        #[arg(long, default_value = "http://127.0.0.1:8080/mcp")]
        endpoint: String,
    },
    /// Run a fixed-size, in-process SDK benchmark. No sockets are opened.
    Benchmark,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("videosim=info".parse()?)
                .add_directive("sim_mcp=info".parse()?),
        )
        .with_writer(std::io::stderr)
        .init();
    if matches!(cli.command, Some(Command::Benchmark)) {
        return benchmark::run().await;
    }
    let token = match std::env::var("VIDEOSIM_MCP_TOKEN") {
        Ok(value) => {
            ensure!(
                (24..=256).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic()),
                "VIDEOSIM_MCP_TOKEN must contain 24–256 printable non-space ASCII characters"
            );
            Some(value)
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => return Err(error).context("read VIDEOSIM_MCP_TOKEN"),
    };
    if let Some(Command::Mcp { endpoint }) = cli.command {
        return sim_mcp::stdio_bridge(
            &endpoint,
            token
                .as_deref()
                .context("set VIDEOSIM_MCP_TOKEN to connect")?,
        )
        .await;
    }

    let media_dir = if let Some(parent) = cli.db.parent().filter(|dir| !dir.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).context("create database directory")?;
        parent.join("media")
    } else {
        PathBuf::from("media")
    };
    let media = Arc::new(MediaLibrary::open(media_dir).map_err(|msg| anyhow::anyhow!(msg))?);
    let repo = Repository::open(&cli.db).await?;
    let mut initial_gb = match repo.get_setting(api::GB_SETTINGS_KEY).await? {
        Some(value) => serde_json::from_value::<GbSettings>(value)
            .unwrap_or_else(|_| sim_proto::gb_settings_from_env()),
        None => sim_proto::gb_settings_from_env(),
    };
    initial_gb.normalize();
    let gb_settings = Arc::new(RwLock::new(initial_gb));

    let mut registry = DriverRegistry::default();
    registry.register(Arc::new(TemplateDriver))?;
    for driver in sim_proto::drivers_with_context(Arc::clone(&gb_settings), Arc::clone(&media)) {
        registry.register(driver)?;
    }
    let engine = Arc::new(Engine::new(registry, repo));
    let listener = TcpListener::bind(SocketAddrV4::new(cli.host, cli.port)).await?;
    let address = listener.local_addr()?;
    let cancel = CancellationToken::new();
    let app = app(
        api::ApiState {
            engine: Arc::clone(&engine),
            gb_settings,
            media,
        },
        token.as_deref(),
        cancel.clone(),
        address.ip().to_string(),
        address.port(),
    );
    tracing::info!(url = %format_args!("http://{address}"), mcp_enabled = token.is_some(), "VideoSim ready");
    let outcome = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            cancel.cancel();
        })
        .await;
    engine.shutdown().await;
    outcome?;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[derive(Clone)]
struct LocalHttp {
    host: String,
    port: u16,
}

fn app(
    state: api::ApiState,
    token: Option<&str>,
    cancel: CancellationToken,
    host: String,
    port: u16,
) -> Router {
    let enabled = token.is_some();
    let engine = Arc::clone(&state.engine);
    let mut app = api::routes(state).route(
        "/api/v1/mcp/info",
        axum::routing::get(move || async move {
            axum::Json(serde_json::json!({"enabled": enabled, "endpoint": "/mcp"}))
        }),
    );
    if let Some(token) = token {
        app = app.merge(sim_mcp::http_routes(engine, token, cancel, &host));
    }
    app.fallback(assets::serve)
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn_with_state(
            LocalHttp { host, port },
            local_request,
        ))
}

async fn local_request(State(local): State<LocalHttp>, req: Request, next: Next) -> Response {
    let host_header = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<axum::http::uri::Authority>().ok());
    let is_loopback_bind = local.host == "127.0.0.1" || local.host == "localhost";
    let valid_host = host_header.as_ref().is_some_and(|h| {
        let port_ok = h.port_u16().unwrap_or(80) == local.port;
        if is_loopback_bind {
            (h.host().eq_ignore_ascii_case("localhost") || h.host() == local.host) && port_ok
        } else {
            port_ok
        }
    });
    if !valid_host {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let host_authority = host_header.as_ref().map(|h| h.as_str()).unwrap_or_default();
        let valid_origin = origin.to_str().ok().is_some_and(|s| {
            s == format!("http://{host_authority}")
                || s == format!("http://{}:{}", local.host, local.port)
                || s == format!("http://localhost:{}", local.port)
                || (local.port == 80
                    && (s == "http://localhost" || s == format!("http://{}", local.host)))
        });
        if !valid_origin {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    next.run(req).await
}
