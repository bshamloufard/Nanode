//! What every call to GitHub's REST API has in common, whoever it is made
//! as.

use reqwest::{Method, RequestBuilder};
use url::Url;

/// Entries asked for in one page of a list; the most GitHub gives.
pub(super) const PER_PAGE: usize = 100;

/// `base` with the segments of `path` added, each escaped. `None` when
/// `base` cannot have a path.
pub(super) fn join(base: &Url, path: &[&str]) -> Option<Url> {
    let mut url = base.clone();
    url.path_segments_mut().ok()?.pop_if_empty().extend(path);
    Some(url)
}

/// The query that asks for `page` of a list.
pub(super) fn page_query(page: usize) -> [(&'static str, String); 2] {
    [("per_page", PER_PAGE.to_string()), ("page", page.to_string())]
}

/// A call to `url` with the headers GitHub asks for. `token` is a user's or
/// an installation's, or the App's JWT. `http` must follow no redirect, so
/// that the token goes nowhere else.
pub(super) fn request(
    http: &reqwest::Client,
    method: Method,
    url: Url,
    api_version: &str,
    token: &str,
) -> RequestBuilder {
    http.request(method, url)
        .bearer_auth(token)
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", api_version)
}
