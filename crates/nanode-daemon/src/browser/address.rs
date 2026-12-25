//! The addresses the browser may be sent to.

use nanode_proto::ErrorInfo;

use super::{code, error};

/// `http`, `https`, `data` and `about:blank` are opened; anything else
/// (`file:`, `chrome:`, `about:` pages that are `chrome:` pages,
/// `view-source:`, `javascript:`, `devtools:`) is refused.
pub fn allowed_url(url: &str) -> Result<String, ErrorInfo> {
    let url = url.trim();
    if url.eq_ignore_ascii_case("about:blank") {
        return Ok("about:blank".to_owned());
    }
    // `localhost:3000/page` parses as the scheme `localhost`: a host and port
    // without a scheme mean http.
    let host_and_port = url.split_once(':').is_some_and(|(host, rest)| {
        !host.is_empty() && !host.contains('/') && rest.starts_with(|c: char| c.is_ascii_digit())
    });
    let parsed = match url::Url::parse(url) {
        Ok(_) if host_and_port => url::Url::parse(&format!("http://{url}"))
            .map_err(|e| error(code::INVALID_REQUEST, format!("{url:?} is not a URL: {e}")))?,
        Ok(parsed) => parsed,
        // `localhost:3000/page` and `example.com` mean http.
        Err(url::ParseError::RelativeUrlWithoutBase) => url::Url::parse(&format!("http://{url}"))
            .map_err(|e| error(code::INVALID_REQUEST, format!("{url:?} is not a URL: {e}")))?,
        Err(e) => return Err(error(code::INVALID_REQUEST, format!("{url:?} is not a URL: {e}"))),
    };
    match parsed.scheme() {
        "http" | "https" | "data" => Ok(parsed.to_string()),
        other => Err(error(
            code::INVALID_REQUEST,
            format!(
                "{other}: URLs are not opened; use http, https or data URLs (serve local files with a web server)"
            ),
        )),
    }
}

#[cfg(test)]
mod url_tests {
    use super::allowed_url;

    #[test]
    fn web_and_data_urls_are_opened_and_local_ones_refused() {
        assert_eq!(
            allowed_url("localhost:3000/page").unwrap(),
            "http://localhost:3000/page"
        );
        assert_eq!(allowed_url("example.com").unwrap(), "http://example.com/");
        assert_eq!(
            allowed_url("https://example.com/a").unwrap(),
            "https://example.com/a"
        );
        assert_eq!(allowed_url("about:blank").unwrap(), "about:blank");
        assert!(allowed_url("data:text/html,hi").is_ok());
        for refused in [
            "file:///etc/passwd",
            "chrome://settings",
            "about:settings",
            "javascript:alert(1)",
            "view-source:http://example.com",
            "devtools://devtools/bundled/inspector.html",
        ] {
            assert!(allowed_url(refused).is_err(), "{refused} was opened");
        }
    }
}
