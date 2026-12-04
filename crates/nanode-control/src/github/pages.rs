//! The browser pages of linking (client-protocol.md, Linking GitHub): no
//! script, no outside resource, every value escaped, not frameable, not
//! cached, and no detail when something went wrong. Nothing on them can
//! finish a link: the link code page has no form or button.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use url::Url;

use crate::store::FoundInstallation;
use crate::text::is_hidden;

/// Most repositories named on the link code page; the rest are counted.
pub const MAX_NAMED: usize = 50;

/// HTML-escape `s` for text and attribute values. A control character
/// becomes a space; a format character (such as a direction override) and
/// a line or paragraph separator are dropped.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => out.push(' '),
            c if is_hidden(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// The address that opens the app with the link code: `app` with
/// `code=<code>` added to its query.
pub fn app_link(app: &Url, code: &str) -> String {
    let mut url = app.clone();
    url.query_pairs_mut().append_pair("code", code);
    url.to_string()
}

fn page(status: StatusCode, title: &str, body: &str) -> Response {
    let html = format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title}</title></head>\n<body>\n<h1>{title}</h1>\n{body}\n</body></html>\n",
        title = escape(title),
    );
    let mut r = (status, html).into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'",
        ),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    r
}

/// Any failure: nothing was linked; no detail.
pub fn failed() -> Response {
    page(
        StatusCode::BAD_REQUEST,
        "GitHub was not linked",
        "<p>Linking did not happen. Start again from the Nanode app.</p>",
    )
}

/// The user reaches more installations or repositories than are read.
pub fn too_many() -> Response {
    page(
        StatusCode::BAD_REQUEST,
        "GitHub was not linked",
        "<p>Linking did not happen: your GitHub account reaches more repositories \
         through Nanode's GitHub App than Nanode reads. Narrow the App's installation \
         to the repositories you want to use, then start again from the Nanode app.</p>",
    )
}

/// The link code page: the GitHub account, the repositories, the code and
/// the warning, and, when the app's address is configured, a plain link
/// that opens the app with the code.
pub fn link_code(github_login: &str, found: &[FoundInstallation], code: &str, app: Option<&Url>) -> Response {
    let mut body = format!(
        "<p>You signed in to GitHub as <strong>{login}</strong>. Linking gives \
         Nanode these repositories:</p>\n",
        login = escape(github_login),
    );
    let total: usize = found.iter().map(|i| i.repos.len()).sum();
    let mut named = 0;
    if total == 0 {
        body.push_str(
            "<p>None: this GitHub account can push to no repository that has Nanode's GitHub App.</p>\n",
        );
    }
    for inst in found.iter().filter(|i| !i.repos.is_empty()) {
        if named >= MAX_NAMED {
            break;
        }
        body.push_str(&format!("<h2>{}</h2>\n<ul>\n", escape(&inst.account)));
        for repo in &inst.repos {
            if named >= MAX_NAMED {
                break;
            }
            body.push_str(&format!("<li>{}</li>\n", escape(&repo.full_name)));
            named += 1;
        }
        body.push_str("</ul>\n");
    }
    if total > named {
        body.push_str(&format!("<p>and {} more.</p>\n", total - named));
    }
    body.push_str(&format!(
        "<p>Nothing is linked yet. To finish, enter this link code in the Nanode \
         app or command line where you started. It works once, for ten minutes.</p>\n\
         <p><code id=\"link-code\">{code}</code></p>\n\
         <p><strong>Enter this code only in your own Nanode app or command line, and \
         never give it to anyone.</strong> If you did not start this yourself, close \
         this page.</p>\n",
        code = escape(code),
    ));
    if let Some(app) = app {
        body.push_str(&format!(
            "<p><a id=\"open-app\" href=\"{href}\">Open the Nanode app</a></p>\n",
            href = escape(&app_link(app, code)),
        ));
    }
    page(StatusCode::OK, "Link GitHub to Nanode", &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_leaves_no_markup() {
        assert_eq!(
            escape("<script>\"a\"&'b'\n</script>"),
            "&lt;script&gt;&quot;a&quot;&amp;&#39;b&#39; &lt;/script&gt;"
        );
    }

    #[test]
    fn escape_drops_format_characters_and_separators() {
        assert_eq!(escape("ab\u{202e}c\u{200b}d\u{2028}e\u{2029}f\u{feff}"), "abcdef");
    }

    #[test]
    fn the_app_link_adds_the_code_to_the_query() {
        let link = |app: &str| app_link(&Url::parse(app).unwrap(), "c-1");
        assert_eq!(
            link("https://app.example.test/link"),
            "https://app.example.test/link?code=c-1"
        );
        assert_eq!(link("nanode://link"), "nanode://link?code=c-1");
        assert_eq!(link("nanode://link?from=web"), "nanode://link?from=web&code=c-1");
        assert_eq!(
            link("https://app.example.test/l?a=1#top"),
            "https://app.example.test/l?a=1&code=c-1#top"
        );
    }
}
