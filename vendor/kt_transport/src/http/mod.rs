use std::{collections::HashMap, future::Future, net::SocketAddr, sync::Arc};

use anyhow::{bail, Result};
use async_trait::async_trait;
use axum::{
    body::Bytes as AxumBytes,
    extract::State,
    http::{header, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{any, get},
    Router,
};
use bytes::Bytes;
use kt_common::{ChannelDirection, ChannelName, MessageFrame};
use tower_http::trace::TraceLayer;

#[derive(Clone, Debug)]
pub struct HttpServerConfig {
    pub bind: SocketAddr,
    pub routes: Vec<HttpChannelRoute>,
}

#[derive(Clone, Debug)]
pub struct HttpChannelRoute {
    pub channel: ChannelName,
    pub direction: ChannelDirection,
    pub method: Method,
    pub path: String,
}

#[async_trait]
pub trait HttpChannelHandler: Clone + Send + Sync + 'static {
    async fn handle_input(
        &self,
        port: ChannelName,
        frame: MessageFrame,
    ) -> Result<Option<ChannelName>>;

    fn get_output(&self, port: &ChannelName) -> Option<Bytes>;

    fn get_output_content_type(&self, _port: &ChannelName) -> &'static str {
        "application/octet-stream"
    }
}

pub struct HttpTransport<H> {
    config: HttpServerConfig,
    handler: H,
}

impl<H> HttpTransport<H>
where
    H: HttpChannelHandler,
{
    pub fn new(config: HttpServerConfig, handler: H) -> Self {
        Self { config, handler }
    }

    pub async fn serve(self) -> Result<()> {
        self.serve_until(std::future::pending::<()>()).await
    }

    pub async fn serve_until<S>(self, shutdown: S) -> Result<()>
    where
        S: Future<Output = ()> + Send + 'static,
    {
        self.serve_until_after_bind(shutdown, |_| {}).await
    }

    pub async fn serve_until_after_bind<S, F>(self, shutdown: S, after_bind: F) -> Result<()>
    where
        S: Future<Output = ()> + Send + 'static,
        F: FnOnce(SocketAddr) + Send + 'static,
    {
        let route_table = Arc::new(RouteTable::from_routes(&self.config.routes)?);
        let state = HttpState {
            handler: self.handler,
            route_table,
        };

        let app = Router::new()
            .route("/health", get(|| async { "ok" }))
            .fallback(any(handle_any::<H>))
            .layer(TraceLayer::new_for_http())
            .with_state(state);

        let listener = tokio::net::TcpListener::bind(self.config.bind).await?;
        let local_addr = listener.local_addr()?;
        after_bind(local_addr);
        tracing::info!(addr = %local_addr, "kt HTTP transport listening");
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown)
            .await?;
        Ok(())
    }
}

#[derive(Clone)]
struct HttpState<H> {
    handler: H,
    route_table: Arc<RouteTable>,
}

#[derive(Clone, Debug)]
struct RouteTable {
    by_method_path: HashMap<(String, String), RouteTarget>,
}

#[derive(Clone, Debug)]
struct RouteTarget {
    channel: ChannelName,
    direction: ChannelDirection,
}

impl RouteTable {
    fn from_routes(routes: &[HttpChannelRoute]) -> Result<Self> {
        let mut by_method_path = HashMap::new();
        for route in routes {
            let key = (
                route.method.as_str().to_string(),
                normalize_path(&route.path),
            );
            if let Some(existing) = by_method_path.insert(
                key.clone(),
                RouteTarget {
                    channel: route.channel.clone(),
                    direction: route.direction,
                },
            ) {
                bail!(
                    "duplicate HTTP route {} {} for channels '{}' and '{}'",
                    key.0,
                    key.1,
                    existing.channel,
                    route.channel
                );
            }
        }
        Ok(Self { by_method_path })
    }

    fn lookup(&self, method: &Method, uri: &Uri) -> Option<&RouteTarget> {
        let key = (method.as_str().to_string(), normalize_path(uri.path()));
        self.by_method_path.get(&key)
    }
}

async fn handle_any<H>(
    State(state): State<HttpState<H>>,
    method: Method,
    uri: Uri,
    body: AxumBytes,
) -> Response
where
    H: HttpChannelHandler,
{
    let Some(target) = state.route_table.lookup(&method, &uri).cloned() else {
        return (
            StatusCode::NOT_FOUND,
            "no configured channel route for request\n",
        )
            .into_response();
    };

    match target.direction {
        ChannelDirection::Input => {
            let frame = MessageFrame::new(body);
            match state.handler.handle_input(target.channel, frame).await {
                Ok(Some(output_channel)) => {
                    (StatusCode::OK, format!("published {output_channel}\n")).into_response()
                }
                Ok(None) => (
                    StatusCode::ACCEPTED,
                    "input latched; waiting for remaining inputs\n",
                )
                    .into_response(),
                Err(err) => (StatusCode::BAD_REQUEST, format!("{err:#}\n")).into_response(),
            }
        }
        ChannelDirection::Output => match state.handler.get_output(&target.channel) {
            Some(bytes) => (
                StatusCode::OK,
                [(
                    header::CONTENT_TYPE,
                    state.handler.get_output_content_type(&target.channel),
                )],
                bytes,
            )
                .into_response(),
            None => (StatusCode::NOT_FOUND, "output has not been published yet\n").into_response(),
        },
    }
}

fn normalize_path(path: &str) -> String {
    if path == "/" {
        return "/".to_string();
    }
    format!("/{}", path.trim_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;
    use std::sync::{Arc, Mutex};

    fn route(
        method: Method,
        path: &str,
        port: &str,
        direction: ChannelDirection,
    ) -> HttpChannelRoute {
        HttpChannelRoute {
            channel: ChannelName::from(port),
            direction,
            method,
            path: path.to_string(),
        }
    }

    #[test]
    fn normalizes_paths_for_route_matching() {
        assert_eq!(normalize_path("/"), "/");
        assert_eq!(normalize_path("input/a"), "/input/a");
        assert_eq!(normalize_path("/input/a"), "/input/a");
        assert_eq!(normalize_path("//input/a//"), "/input/a");
    }

    #[test]
    fn route_table_rejects_duplicate_method_path_after_normalization() {
        let routes = vec![
            route(Method::POST, "input/a", "a", ChannelDirection::Input),
            route(Method::POST, "/input/a/", "b", ChannelDirection::Input),
        ];

        let err = RouteTable::from_routes(&routes).unwrap_err();

        assert!(err.to_string().contains("duplicate HTTP route"));
    }

    #[test]
    fn route_table_allows_same_path_for_different_methods() {
        let routes = vec![
            route(Method::POST, "/sample", "in", ChannelDirection::Input),
            route(Method::GET, "/sample", "out", ChannelDirection::Output),
        ];

        let table = RouteTable::from_routes(&routes).unwrap();
        let post = table
            .lookup(&Method::POST, &Uri::from_str("/sample").unwrap())
            .unwrap();
        let get = table
            .lookup(&Method::GET, &Uri::from_str("/sample").unwrap())
            .unwrap();

        assert_eq!(post.channel.as_str(), "in");
        assert_eq!(post.direction, ChannelDirection::Input);
        assert_eq!(get.channel.as_str(), "out");
        assert_eq!(get.direction, ChannelDirection::Output);
    }

    #[test]
    fn route_table_returns_none_for_unconfigured_route() {
        let routes = vec![route(Method::GET, "/out", "out", ChannelDirection::Output)];
        let table = RouteTable::from_routes(&routes).unwrap();

        assert!(table
            .lookup(&Method::POST, &Uri::from_str("/out").unwrap())
            .is_none());
        assert!(table
            .lookup(&Method::GET, &Uri::from_str("/missing").unwrap())
            .is_none());
    }

    #[derive(Clone, Default)]
    struct TestHandler {
        inputs: Arc<Mutex<Vec<(ChannelName, Bytes)>>>,
        output: Arc<Mutex<Option<Bytes>>>,
        fail_input: bool,
    }

    #[async_trait]
    impl HttpChannelHandler for TestHandler {
        async fn handle_input(
            &self,
            port: ChannelName,
            frame: MessageFrame,
        ) -> Result<Option<ChannelName>> {
            if self.fail_input {
                bail!("intentional input failure");
            }
            self.inputs
                .lock()
                .expect("test input mutex poisoned")
                .push((port, frame.bytes));
            Ok(None)
        }

        fn get_output(&self, _port: &ChannelName) -> Option<Bytes> {
            self.output
                .lock()
                .expect("test output mutex poisoned")
                .clone()
        }

        fn get_output_content_type(&self, _port: &ChannelName) -> &'static str {
            "text/plain; charset=utf-8"
        }
    }

    fn test_state(handler: TestHandler) -> HttpState<TestHandler> {
        HttpState {
            handler,
            route_table: Arc::new(
                RouteTable::from_routes(&[
                    route(Method::POST, "/in", "in", ChannelDirection::Input),
                    route(Method::GET, "/out", "out", ChannelDirection::Output),
                ])
                .unwrap(),
            ),
        }
    }

    #[tokio::test]
    async fn http_transport_handles_input_output_and_missing_routes() {
        let handler = TestHandler::default();
        *handler.output.lock().unwrap() = Some(Bytes::from_static(b"hello"));
        let state = test_state(handler.clone());

        let missing = handle_any(
            State(state.clone()),
            Method::GET,
            Uri::from_static("/missing"),
            AxumBytes::new(),
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        let input = handle_any(
            State(state.clone()),
            Method::POST,
            Uri::from_static("/in"),
            AxumBytes::from_static(b"abc"),
        )
        .await;
        assert_eq!(input.status(), StatusCode::ACCEPTED);
        assert_eq!(handler.inputs.lock().unwrap()[0].0.as_str(), "in");
        assert_eq!(
            handler.inputs.lock().unwrap()[0].1,
            Bytes::from_static(b"abc")
        );

        let output = handle_any(
            State(state),
            Method::GET,
            Uri::from_static("/out"),
            AxumBytes::new(),
        )
        .await;
        assert_eq!(output.status(), StatusCode::OK);
        assert_eq!(
            output.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn http_transport_returns_bad_request_for_input_handler_errors_and_404_for_unpublished_output(
    ) {
        let state = test_state(TestHandler {
            fail_input: true,
            ..Default::default()
        });

        let input = handle_any(
            State(state.clone()),
            Method::POST,
            Uri::from_static("/in"),
            AxumBytes::from_static(b"abc"),
        )
        .await;
        assert_eq!(input.status(), StatusCode::BAD_REQUEST);

        let output = handle_any(
            State(state),
            Method::GET,
            Uri::from_static("/out"),
            AxumBytes::new(),
        )
        .await;
        assert_eq!(output.status(), StatusCode::NOT_FOUND);
    }
}
