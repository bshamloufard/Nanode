//! The two provider APIs the proxy speaks: what differs between them, the
//! requests sent, and which headers pass either way.

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, header};
use nanode_proto::ModelProvider;

use super::ModelProxyState;
use super::usage::Dialect;
use crate::config::{Config, trimmed};
use crate::seams::ModelCredential;

/// Which provider's API a route speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wire {
    Anthropic,
    OpenAi,
}

impl Wire {
    pub(super) fn provider(self) -> ModelProvider {
        match self {
            Wire::Anthropic => ModelProvider::Anthropic,
            Wire::OpenAi => ModelProvider::Openai,
        }
    }

    pub(super) fn allowed_models(self, config: &Config) -> &[String] {
        match self {
            Wire::Anthropic => &config.anthropic.allowed_models,
            Wire::OpenAi => &config.openai.allowed_models,
        }
    }

    pub(super) fn effort_key(self) -> &'static str {
        match self {
            Wire::Anthropic => "output_config",
            Wire::OpenAi => "reasoning",
        }
    }

    pub(super) fn dialect(self) -> Dialect {
        match self {
            Wire::Anthropic => Dialect::Anthropic,
            Wire::OpenAi => Dialect::OpenAi,
        }
    }

    /// The header the provider names its request id in.
    pub(super) fn request_id_header(self) -> &'static str {
        match self {
            Wire::Anthropic => "request-id",
            Wire::OpenAi => "x-request-id",
        }
    }
}

pub(super) fn anthropic_request(
    s: &ModelProxyState,
    path: &str,
    client: &HeaderMap,
    credential: &ModelCredential,
    body: Bytes,
) -> reqwest::RequestBuilder {
    let url = format!("{}{path}", trimmed(&s.config.anthropic.base_url));
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let version = client
        .get("anthropic-version")
        .cloned()
        .or_else(|| HeaderValue::from_str(&s.config.anthropic.version_default).ok());
    if let Some(v) = version {
        headers.insert(HeaderName::from_static("anthropic-version"), v);
    }
    if let Some(betas) = allowed_betas(client, &s.config.anthropic.allowed_betas) {
        headers.insert(HeaderName::from_static("anthropic-beta"), betas);
    }
    if let Ok(mut key) = HeaderValue::from_str(credential.secret.expose()) {
        key.set_sensitive(true);
        headers.insert(HeaderName::from_static("x-api-key"), key);
    }
    s.http.post(url).headers(headers).body(body)
}

pub(super) fn openai_request(
    s: &ModelProxyState,
    credential: &ModelCredential,
    body: Bytes,
) -> reqwest::RequestBuilder {
    let url = format!("{}/responses", trimmed(&s.config.openai.base_url));
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(mut auth) = HeaderValue::from_str(&format!("Bearer {}", credential.secret.expose())) {
        auth.set_sensitive(true);
        headers.insert(header::AUTHORIZATION, auth);
    }
    s.http.post(url).headers(headers).body(body)
}

/// The client's `anthropic-beta` values that are on the allowlist, in the
/// order sent, as one comma-separated header. Others are dropped, not
/// refused: a beta can turn on server-side features whose cost the meter
/// does not see.
fn allowed_betas<S: AsRef<str>>(client: &HeaderMap, allowed: &[S]) -> Option<HeaderValue> {
    let mut kept: Vec<&str> = Vec::new();
    for value in client.get_all("anthropic-beta") {
        let Ok(value) = value.to_str() else { continue };
        for beta in value.split(',').map(str::trim) {
            if allowed.iter().any(|a| a.as_ref() == beta) && !kept.contains(&beta) {
                kept.push(beta);
            }
        }
    }
    if kept.is_empty() {
        return None;
    }
    HeaderValue::from_str(&kept.join(",")).ok()
}

/// The provider's headers, less what must not reach the sandbox or does not
/// survive re-framing.
pub(super) fn response_headers(upstream: &HeaderMap) -> HeaderMap {
    // Headers the `connection` header names are hop-by-hop too.
    let named_by_connection: Vec<String> = upstream
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .collect();
    let mut out = HeaderMap::new();
    for (name, value) in upstream {
        let n = name.as_str();
        let dropped = matches!(
            n,
            "connection"
                | "keep-alive"
                | "proxy-connection"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "content-length"
                | "set-cookie"
        ) || n.starts_with("anthropic-organization")
            || n.starts_with("anthropic-workspace")
            || n.starts_with("openai-organization")
            || n.starts_with("openai-project")
            || n.starts_with("x-nanode-")
            || named_by_connection.iter().any(|c| c == n);
        if !dropped {
            out.append(name.clone(), value.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_allowed_betas_pass() {
        let allowed = ["a-1".to_owned(), "b-2".to_owned()];
        let mut h = HeaderMap::new();
        assert_eq!(allowed_betas(&h, &allowed), None);
        h.append("anthropic-beta", HeaderValue::from_static("x-9"));
        assert_eq!(allowed_betas(&h, &allowed), None);
        h.append("anthropic-beta", HeaderValue::from_static("b-2 , x-8,a-1"));
        h.append("anthropic-beta", HeaderValue::from_static("a-1"));
        assert_eq!(allowed_betas(&h, &allowed).unwrap(), "b-2,a-1");
        assert_eq!(allowed_betas::<&str>(&h, &[]), None);
    }

    #[test]
    fn the_default_betas_keep_only_those_that_change_request_handling() {
        let mut h = HeaderMap::new();
        h.append(
            "anthropic-beta",
            HeaderValue::from_static(
                "oauth-2025-04-20,interleaved-thinking-2025-05-14,dangerous-tool-use-2026-09-03,\
                 context-1m-2025-08-07,advisor-tool-2026-03-01,fast-mode-2026-02-01,effort-2025-11-24,\
                 server-side-fallback-2026-07-01,web-search-2025-03-05",
            ),
        );
        assert_eq!(
            allowed_betas(&h, &Config::for_tests().anthropic.allowed_betas).unwrap(),
            "interleaved-thinking-2025-05-14,context-1m-2025-08-07,effort-2025-11-24"
        );
    }
}
