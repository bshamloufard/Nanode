//! The two browser pages of linking (client-protocol.md, Linking GitHub):
//! no script, no outside resource, every value escaped, not frameable,
//! not cached, and no detail when something went wrong.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::store::FoundInstallation;

/// Most repositories named on the confirmation page; the rest are counted.
pub const MAX_NAMED: usize = 50;

/// HTML-escape `s` for text and attribute values.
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
            c => out.push(c),
        }
    }
    out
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

/// The confirmation page: both accounts, the repositories, one button.
pub fn confirm(
    account_label: &str,
    github_login: &str,
    found: &[FoundInstallation],
    confirm_value: &str,
) -> Response {
    let mut body = format!(
        "<p>Link the GitHub account <strong>{login}</strong> to the Nanode account \
         <strong>{label}</strong>?</p>\n<p>Nanode will be able to work on these \
         repositories for that Nanode account:</p>\n",
        login = escape(github_login),
        label = escape(account_label),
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
        "<p>If you did not start this from your own Nanode app, close this page.</p>\n\
         <form method=\"post\" action=\"callback/confirm\">\
         <input type=\"hidden\" name=\"confirm\" value=\"{value}\">\
         <button type=\"submit\">Link</button></form>",
        value = escape(confirm_value),
    ));
    page(StatusCode::OK, "Link GitHub to Nanode", &body)
}

/// The link was written.
pub fn done(github_login: &str) -> Response {
    page(
        StatusCode::OK,
        "GitHub linked",
        &format!(
            "<p>The GitHub account <strong>{}</strong> is linked. You can go back to the Nanode app.</p>",
            escape(github_login)
        ),
    )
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
}
