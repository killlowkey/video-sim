use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::{
    ErrorData, RoleClient, RoleServer, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::*,
    service::{Peer, RequestContext},
    tool, tool_handler, tool_router,
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::StreamableHttpClientTransportConfig,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use sim_engine::Engine;
use sim_sdk::{CreateDevice, McpSettings, empty_config};
use std::{
    sync::{Arc, RwLock},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Simulator {
    engine: Arc<Engine>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeviceId {
    /// Device ID returned by create_device or list_devices.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeviceAction {
    id: String,
    /// Action listed in the device driver's descriptor.
    action: String,
    #[serde(default = "empty_config")]
    params: Value,
}

impl Simulator {
    fn new(engine: Arc<Engine>) -> Self {
        Self {
            engine,
            tool_router: Self::tool_router(),
        }
    }
}

fn result<T: serde::Serialize>(
    tool: &'static str,
    value: Result<T, sim_engine::Error>,
) -> CallToolResult {
    tracing::info!(tool, success = value.is_ok(), "MCP tool call");
    match value {
        Ok(data) => CallToolResult::structured(json!({"data": data})),
        Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
    }
}

#[tool_router]
impl Simulator {
    #[tool(
        description = "List registered simulator drivers and their configuration and action schemas."
    )]
    fn list_protocol_drivers(&self) -> CallToolResult {
        result("list_protocol_drivers", Ok(self.engine.drivers()))
    }

    #[tool(description = "List simulator device configurations.")]
    async fn list_devices(&self) -> CallToolResult {
        result("list_devices", self.engine.list().await)
    }

    #[tool(description = "Create one stopped simulator device using a registered driver.")]
    async fn create_device(&self, Parameters(input): Parameters<CreateDevice>) -> CallToolResult {
        result("create_device", self.engine.create(input).await)
    }

    #[tool(
        description = "Start one configured simulator device. Network destinations are configured by the operator."
    )]
    async fn start_device(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        result("start_device", self.engine.start(&input.id).await)
    }

    #[tool(description = "Read the runtime state of one simulator device.")]
    async fn get_device_state(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        result("get_device_state", self.engine.snapshot(&input.id).await)
    }

    #[tool(description = "Stop one simulator device while keeping its configuration.")]
    async fn stop_device(&self, Parameters(input): Parameters<DeviceId>) -> CallToolResult {
        result("stop_device", self.engine.stop(&input.id).await)
    }

    #[tool(description = "Invoke a declared action on one running simulator device.")]
    async fn invoke_device_action(
        &self,
        Parameters(input): Parameters<DeviceAction>,
    ) -> CallToolResult {
        result(
            "invoke_device_action",
            self.engine
                .action(&input.id, &input.action, input.params)
                .await,
        )
    }
}

fn server_info() -> ServerConfig {
    ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
        .with_server_info(Implementation::new("VideoSim", env!("CARGO_PKG_VERSION")))
        .with_instructions("Use list_protocol_drivers to discover available simulator capabilities before creating devices.")
}

const DEVICES_URI: &str = "videosim://devices";
const DRIVERS_URI: &str = "videosim://drivers";

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Simulator {
    fn get_info(&self) -> ServerConfig {
        server_info()
    }

    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(vec![
            Resource::new(DEVICES_URI, "Devices").with_mime_type("application/json"),
            Resource::new(DRIVERS_URI, "Drivers").with_mime_type("application/json"),
        ]))
    }

    async fn read_resource(
        &self,
        input: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let body = match input.uri.as_str() {
            DEVICES_URI => json!(
                self.engine
                    .list()
                    .await
                    .map_err(|err| ErrorData::internal_error(err.to_string(), None))?
            ),
            DRIVERS_URI => json!(self.engine.drivers()),
            _ => return Err(ErrorData::invalid_params("Unknown resource", None)),
        };
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(body.to_string(), input.uri).with_mime_type("application/json"),
        ])
        .into())
    }
}

pub fn http_routes(
    engine: Arc<Engine>,
    token: &str,
    cancel: CancellationToken,
    host: &str,
) -> Router {
    let settings = Arc::new(RwLock::new(McpSettings {
        enabled: true,
        auth_enabled: true,
        token: token.to_owned(),
    }));
    http_routes_dynamic(engine, settings, cancel, host)
}

pub fn http_routes_dynamic(
    engine: Arc<Engine>,
    settings: Arc<RwLock<McpSettings>>,
    cancel: CancellationToken,
    host: &str,
) -> Router {
    let handler = Simulator::new(engine);
    let allowed_hosts: Vec<String> = if host == "0.0.0.0" {
        Vec::new()
    } else if host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") {
        vec!["localhost".into(), "127.0.0.1".into()]
    } else {
        vec!["localhost".into(), "127.0.0.1".into(), host.to_owned()]
    };
    let service = StreamableHttpService::<_, LocalSessionManager>::new(
        move || Ok(handler.clone()),
        Default::default(),
        StreamableHttpServerConfig::default()
            .with_allowed_hosts(allowed_hosts)
            .with_cancellation_token(cancel)
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_max_request_body_bytes(32 * 1024)
            .enforce_origin_validation(),
    );
    Router::new()
        .route_service("/mcp", service)
        .route_layer(middleware::from_fn_with_state(settings, authenticate))
}

async fn authenticate(
    State(settings): State<Arc<RwLock<McpSettings>>>,
    req: Request,
    next: Next,
) -> Response {
    let (enabled, auth_enabled, token) = {
        let guard = settings.read().unwrap();
        (guard.enabled, guard.auth_enabled, guard.token.clone())
    };
    if !enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !auth_enabled {
        return next.run(req).await;
    }
    if token.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let expected = format!("Bearer {token}");
    let header = req.headers().get(header::AUTHORIZATION);
    if header.is_some_and(|h| bool::from(h.as_bytes().ct_eq(expected.as_bytes()))) {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response()
    }
}

struct Bridge(Peer<RoleClient>);

fn bridge_error(err: rmcp::service::ServiceError) -> ErrorData {
    if let rmcp::service::ServiceError::McpError(error) = err {
        return error;
    }
    ErrorData::internal_error("VideoSim MCP endpoint is unavailable", None)
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        server_info()
    }

    async fn list_tools(
        &self,
        input: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.0.list_tools(input).await.map_err(bridge_error)
    }

    async fn call_tool(
        &self,
        input: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.0
            .call_tool(input)
            .await
            .map(CallToolResponse::Complete)
            .map_err(bridge_error)
    }

    async fn list_resources(
        &self,
        input: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        self.0.list_resources(input).await.map_err(bridge_error)
    }

    async fn read_resource(
        &self,
        input: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.0
            .read_resource(input)
            .await
            .map(ReadResourceResponse::Complete)
            .map_err(bridge_error)
    }
}

pub async fn stdio_bridge(endpoint: &str, token: Option<&str>) -> anyhow::Result<()> {
    let url = url::Url::parse(endpoint)?;
    anyhow::ensure!(
        url.scheme() == "http"
            && matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
            && url.path() == "/mcp"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "MCP stdio bridge requires an IPv4 loopback HTTP /mcp URL"
    );
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let mut config = StreamableHttpClientTransportConfig::with_uri(endpoint.to_owned());
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        config = config.auth_header(tok);
    }
    let upstream = ClientConfig::default()
        .serve(StreamableHttpClientTransport::with_client(http, config))
        .await?;
    let server = Bridge(upstream.peer().clone())
        .serve(rmcp::transport::stdio())
        .await?;
    server.waiting().await?;
    upstream.cancel().await?;
    Ok(())
}
