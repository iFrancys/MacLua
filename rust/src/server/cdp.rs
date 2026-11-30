//! Chrome DevTools Protocol (CDP) async WebSocket client for Steam CEF on port 8080.
//!
//! Uses `Box<tungstenite::Error>` to keep `Result` return sizes small (`clippy::result_large_err`)
//! and enforces strict timeouts on every WebSocket handshake and RPC roundtrip so a stalled
//! Steam tab never blocks the bridge daemon.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

pub const CDP_HOST: &str = "127.0.0.1";
pub const CDP_PORT: u16 = 8080;
pub const CDP_JSON_URL: &str = "http://127.0.0.1:8080/json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpTab {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    pub ws_url: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum CdpError {
    #[error("HTTP error fetching tab list: {0}")]
    Http(#[from] Box<reqwest::Error>),
    #[error("WebSocket error: {0}")]
    Ws(#[from] Box<tokio_tungstenite::tungstenite::Error>),
    #[error("CDP operation timed out")]
    Timeout,
    #[error("CDP connection closed before response")]
    Closed,
}

/// Fast non-blocking TCP probe to check if Steam CEF remote debugging is listening on 127.0.0.1:8080.
pub async fn is_cdp_available(probe_timeout: Duration) -> bool {
    timeout(probe_timeout, TcpStream::connect((CDP_HOST, CDP_PORT)))
        .await
        .is_ok_and(|res| res.is_ok())
}

/// Fetches the list of open CEF targets from `http://127.0.0.1:8080/json`.
pub async fn fetch_tabs(client: &reqwest::Client) -> Result<Vec<CdpTab>, CdpError> {
    let res = client
        .get(CDP_JSON_URL)
        .header("User-Agent", "MacLua")
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .map_err(Box::new)?;
    let tabs: Vec<CdpTab> = res.json().await.map_err(Box::new)?;
    Ok(tabs)
}

/// Ephemeral scoped CDP WebSocket session with per-command timeouts.
pub struct CdpSession {
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    next_id: u64,
    op_timeout: Duration,
}

impl CdpSession {
    pub async fn connect(ws_url: &str, op_timeout: Duration) -> Result<Self, CdpError> {
        let (ws, _) = timeout(op_timeout, connect_async(ws_url))
            .await
            .map_err(|_| CdpError::Timeout)?
            .map_err(Box::new)?;
        Ok(Self {
            ws,
            next_id: 1,
            op_timeout,
        })
    }

    /// Sends a CDP method call and awaits the matching `id` response JSON.
    pub async fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, CdpError> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = serde_json::json!({
            "id": id,
            "method": method,
            "params": params,
        });

        timeout(self.op_timeout, self.ws.send(Message::Text(payload.to_string())))
            .await
            .map_err(|_| CdpError::Timeout)?
            .map_err(Box::new)?;

        let fut = async {
            while let Some(frame) = self.ws.next().await {
                match frame.map_err(Box::new)? {
                    Message::Text(txt) => {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                            if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                                return Ok(v);
                            }
                        }
                    }
                    Message::Ping(p) => {
                        let _ = self.ws.send(Message::Pong(p)).await;
                    }
                    Message::Close(_) => return Err(CdpError::Closed),
                    _ => {}
                }
            }
            Err(CdpError::Closed)
        };

        timeout(self.op_timeout, fut)
            .await
            .map_err(|_| CdpError::Timeout)?
    }

    /// Evaluates a JS expression (supporting `awaitPromise: true`) and returns stringified result value.
    pub async fn evaluate(&mut self, expression: &str) -> Result<Option<String>, CdpError> {
        let resp = self
            .call(
                "Runtime.evaluate",
                serde_json::json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": true,
                }),
            )
            .await?;

        let val = resp
            .pointer("/result/result/value")
            .and_then(|v| match v {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Bool(b) => Some(b.to_string()),
                serde_json::Value::Number(n) => Some(n.to_string()),
                serde_json::Value::Null => None,
                other => Some(other.to_string()),
            });
        Ok(val)
    }

    /// Registers a script to execute automatically on every new document load in this tab.
    pub async fn add_script_on_new_document(&mut self, source: &str) -> Result<(), CdpError> {
        let _ = self.call("Page.enable", serde_json::json!({})).await;
        let _ = self
            .call(
                "Page.addScriptToEvaluateOnNewDocument",
                serde_json::json!({ "source": source }),
            )
            .await?;
        Ok(())
    }

    pub async fn close(mut self) {
        let _ = timeout(Duration::from_millis(300), self.ws.close(None)).await;
    }
}
