//! Bridge server token authentication and CORS protection.
//!
//! Security properties:
//! - Cryptographic randomness via OS CSPRNG (`getrandom`), failing closed on error (no weak fallback).
//! - Atomic `0600` creation via `atomic_write` (no permissions TOCTOU window).
//! - Constant-time token verification using `subtle::ConstantTimeEq`.
//! - Token loaded once into `AppState` (zero per-request disk I/O).
//! - Query-string `?token=` restricted exclusively to `/events` (EventSource/SSE).

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{HeaderName, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use subtle::ConstantTimeEq;
use tower_http::cors::{AllowOrigin, CorsLayer};

use crate::server::routes::AppState;
use crate::util::atomic::{atomic_write, ensure_private_dir};
use crate::util::paths::MacLuaPaths;

pub const TOKEN_LEN: usize = 64; // 32 random bytes hex-encoded

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("OS CSPRNG failed while generating bridge token: {0}")]
    RandomFailed(String),
    #[error("I/O error accessing bridge token: {0}")]
    Io(#[from] std::io::Error),
}

/// Reads or cryptographically generates the 32-byte hex bridge token with atomic `0600` permissions.
pub fn get_or_create_token(paths: &MacLuaPaths) -> Result<String, AuthError> {
    let path = paths.token_path();
    if let Ok(content) = std::fs::read_to_string(&path) {
        let trimmed = content.trim();
        if trimmed.len() >= TOKEN_LEN && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(trimmed.to_string());
        }
    }

    ensure_private_dir(paths.maclua_support_dir())?;

    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| AuthError::RandomFailed(e.to_string()))?;

    let token = hex::encode(bytes);
    atomic_write(&path, token.as_bytes(), Some(0o600))?;
    Ok(token)
}

/// Creates a CORS layer restricted to Steam Store and local MacLua origins.
pub fn cors_layer() -> CorsLayer {
    let allowed_origins = [
        HeaderValue::from_static("https://store.steampowered.com"),
        HeaderValue::from_static("https://steamloopback.host"),
        HeaderValue::from_static("http://127.0.0.1:6767"),
        HeaderValue::from_static("http://localhost:6767"),
    ];

    CorsLayer::new()
        .allow_origin(AllowOrigin::list(allowed_origins))
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers([
            axum::http::header::CONTENT_TYPE,
            axum::http::header::AUTHORIZATION,
            HeaderName::from_static("x-maclua-token"),
        ])
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    if a_bytes.len() != b_bytes.len() {
        return false;
    }
    bool::from(a_bytes.ct_eq(b_bytes))
}

/// Axum middleware enforcing `X-MacLua-Token` on protected endpoints (and `?token=` on `/events` SSE only).
pub async fn auth_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path == "/health" || path == "/icon" {
        return next.run(req).await;
    }

    let expected = state.token.as_str();

    if let Some(token_header) = req.headers().get("x-maclua-token") {
        if let Ok(token_str) = token_header.to_str() {
            if constant_time_eq(token_str, expected) {
                return next.run(req).await;
            }
        }
    }

    // EventSource in browsers cannot send custom headers, so allow `?token=` on `/events` only.
    if path == "/events" {
        if let Some(query) = req.uri().query() {
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "token" && constant_time_eq(v, expected) {
                        return next.run(req).await;
                    }
                }
            }
        }
    }

    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({"error": "Unauthorized: missing or invalid token"})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_checks_exact_match() {
        assert!(constant_time_eq("abcdef0123", "abcdef0123"));
        assert!(!constant_time_eq("abcdef0123", "abcdef0124"));
        assert!(!constant_time_eq("short", "longer"));
    }

    #[test]
    fn get_or_create_token_is_persistent_and_private() {
        let mut rnd = [0u8; 6];
        let _ = getrandom::getrandom(&mut rnd);
        let home = std::env::temp_dir().join(format!("maclua_auth_{}", hex::encode(rnd)));
        let paths = MacLuaPaths::from_home(&home);

        let t1 = get_or_create_token(&paths).unwrap();
        assert_eq!(t1.len(), TOKEN_LEN);
        let t2 = get_or_create_token(&paths).unwrap();
        assert_eq!(t1, t2);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(paths.token_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = std::fs::remove_dir_all(&home);
    }
}
