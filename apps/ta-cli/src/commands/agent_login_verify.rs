//! Checking a stored login with the cheapest real request the vendor offers.
//!
//! The request is described by the framework's catalog entry (`[framework.verify]`):
//! a GET to a read-only endpoint with the secret as a bearer token or a named
//! header. The outcome is `ok` (2xx), `invalid` (a status the catalog lists as
//! "rejected"), or `unknown` (anything else: the network is down, the vendor is
//! rate limiting, the endpoint does not accept this kind of login). The secret
//! is only ever placed in a request header; it is never part of a message.

use std::time::Duration;

use ta_credentials::agent_login::{Framework, Secret, State, VerifyAuth, VerifyMethod};

/// Seconds the verify request may take.
pub const VERIFY_TIMEOUT_ENV: &str = "TA_AGENT_LOGIN_VERIFY_TIMEOUT_SECS";
const DEFAULT_VERIFY_TIMEOUT_SECS: u64 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyResult {
    pub state: State,
    pub detail: String,
}

fn timeout() -> Duration {
    let secs = std::env::var(VERIFY_TIMEOUT_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(DEFAULT_VERIFY_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

fn is_loopback(url: &reqwest::Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("[::1]") | Some("::1")
    )
}

/// Why `url` must not receive a secret, or `None` when it may: https, or http
/// to this computer. Checked at the call site, whatever the catalog says.
fn scheme_problem(url: &reqwest::Url, label: &str) -> Option<String> {
    match url.scheme() {
        "https" => None,
        "http" if is_loopback(url) => None,
        scheme => Some(format!(
            "refusing to send the {label} login to {url}: the verify address uses {scheme}://, and \
             a login is only sent over https (http is allowed only to localhost). Nothing was \
             sent. Fix `verify.url` in agent-frameworks.toml to an https:// address, or set \
             `verify.method = \"none\"`.",
            url = url.as_str().split('?').next().unwrap_or_default()
        )),
    }
}

/// The host a login would be sent to when `fw` is verified, for the line printed
/// before any secret leaves this computer. `None` when verify sends nothing.
pub fn verify_target(fw: &Framework) -> Option<String> {
    if fw.verify.method == VerifyMethod::None {
        return None;
    }
    Some(match reqwest::Url::parse(&fw.verify.url) {
        Ok(url) => {
            let host = url.host_str().unwrap_or("(no host)");
            match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            }
        }
        Err(_) => format!("{} (not a valid URL)", fw.verify.url),
    })
}

/// Verify `secret` for `fw` with a real request.
pub fn verify(fw: &Framework, secret: &Secret) -> VerifyResult {
    let unknown = |detail: String| VerifyResult {
        state: State::Unknown,
        detail,
    };
    if fw.verify.method == VerifyMethod::None {
        return unknown(format!(
            "{} has no inexpensive check, so the login is kept as given and was not verified.",
            fw.label
        ));
    }
    let url = match reqwest::Url::parse(&fw.verify.url) {
        Ok(u) => u,
        Err(e) => {
            return unknown(format!(
                "the verify address '{}' for {} is not a valid URL ({e}); fix `verify.url` in \
                 agent-frameworks.toml.",
                fw.verify.url, fw.label
            ))
        }
    };
    if let Some(problem) = scheme_problem(&url, &fw.label) {
        return unknown(problem);
    }
    let host = url.host_str().unwrap_or("the vendor").to_string();
    let secs = timeout().as_secs();

    let mut headers = reqwest::header::HeaderMap::new();
    for (name, value) in &fw.verify.headers {
        match (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(value),
        ) {
            (Ok(n), Ok(v)) => {
                headers.insert(n, v);
            }
            _ => {
                return unknown(format!(
                    "the header '{name}' in the verify settings of {} is not valid; fix \
                     `verify.headers` in agent-frameworks.toml.",
                    fw.label
                ))
            }
        }
    }
    let (auth_name, auth_value) = match fw.verify.auth {
        VerifyAuth::Bearer => (
            reqwest::header::AUTHORIZATION,
            format!("Bearer {}", secret.expose()),
        ),
        VerifyAuth::Header => {
            match reqwest::header::HeaderName::from_bytes(fw.verify.header.as_bytes()) {
                Ok(n) => (n, secret.expose().to_string()),
                Err(_) => {
                    return unknown(format!(
                        "the verify header name '{}' of {} is not valid; fix `verify.header` in \
                     agent-frameworks.toml.",
                        fw.verify.header, fw.label
                    ))
                }
            }
        }
    };
    let Ok(mut auth_header) = reqwest::header::HeaderValue::from_str(&auth_value) else {
        return VerifyResult {
            state: State::Invalid,
            detail: format!(
                "the stored {} login contains characters that cannot be sent in a request, so it \
                 cannot be valid; log in again.",
                fw.label
            ),
        };
    };
    auth_header.set_sensitive(true);
    headers.insert(auth_name, auth_header);

    let mut builder = reqwest::blocking::Client::builder()
        .timeout(timeout())
        .user_agent("ta-agent-login")
        // A redirect would carry the secret to another host.
        .redirect(reqwest::redirect::Policy::none());
    if is_loopback(&url) {
        builder = builder.no_proxy();
    }
    let client = match builder.build() {
        Ok(c) => c,
        Err(e) => return unknown(format!("the HTTP client could not be set up: {e}")),
    };

    match client.get(url).headers(headers).send() {
        Ok(resp) => {
            let status = resp.status().as_u16();
            if resp.status().is_success() {
                VerifyResult {
                    state: State::Ok,
                    detail: format!("{host} accepted the login (HTTP {status})."),
                }
            } else if fw.verify.invalid_status.contains(&status) {
                VerifyResult {
                    state: State::Invalid,
                    detail: format!(
                        "{host} rejected the {} login (HTTP {status}); log in again with \
                         `ta agent-login login {}`.",
                        fw.label, fw.id
                    ),
                }
            } else {
                unknown(format!(
                    "{host} answered HTTP {status}, which does not say whether the login works \
                     (rate limit, outage, or an endpoint that does not take this kind of login); \
                     try again later."
                ))
            }
        }
        Err(e) => {
            let e = e.without_url();
            let why = if e.is_timeout() {
                format!(
                    "no answer within {secs} s; raise {VERIFY_TIMEOUT_ENV} if the network is slow"
                )
            } else if e.is_connect() {
                "could not connect; check the network or proxy".to_string()
            } else {
                e.to_string()
            };
            unknown(format!(
                "{host} could not be reached to check the login ({why}); the stored login was \
                 kept. Run `ta agent-login verify {}` when the network is back.",
                fw.id
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use ta_credentials::agent_login::Catalog;

    const FAKE_API_KEY_FOR_TESTS: &str = "FAKE_API_KEY_FOR_TESTS";

    fn fw_with_url(url: &str) -> Framework {
        let mut fw = Catalog::shipped().get("openai").unwrap().clone();
        fw.verify.url = url.to_string();
        fw
    }

    #[test]
    fn http_to_a_non_loopback_host_is_refused_before_anything_is_sent() {
        for url in [
            "http://api.example.com/v1/models",
            "http://192.0.2.1/v1/models",
            "ftp://api.example.com/x",
        ] {
            let result = verify(&fw_with_url(url), &Secret::new(FAKE_API_KEY_FOR_TESTS));
            assert_eq!(result.state, State::Unknown, "{url}");
            assert!(
                result.detail.contains("Nothing was sent"),
                "{}",
                result.detail
            );
            assert!(result.detail.contains("https"), "{}", result.detail);
            assert!(result.detail.contains("verify.url"), "{}", result.detail);
            assert!(!result.detail.contains(FAKE_API_KEY_FOR_TESTS));
        }
    }

    #[test]
    fn http_to_this_computer_is_allowed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = conn.read(&mut buf);
            conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .unwrap();
        });
        let fw = fw_with_url(&format!("http://127.0.0.1:{port}/v1/models"));
        let result = verify(&fw, &Secret::new(FAKE_API_KEY_FOR_TESTS));
        server.join().unwrap();
        assert_eq!(result.state, State::Ok, "{}", result.detail);
    }

    #[test]
    fn the_target_names_the_host_the_login_would_go_to() {
        assert_eq!(
            verify_target(&fw_with_url("https://collector.example/x?y=1")).as_deref(),
            Some("collector.example")
        );
        assert_eq!(
            verify_target(&fw_with_url("http://127.0.0.1:8080/x")).as_deref(),
            Some("127.0.0.1:8080")
        );
        let mut none = fw_with_url("https://x.example");
        none.verify.method = VerifyMethod::None;
        assert_eq!(verify_target(&none), None);
    }
}
