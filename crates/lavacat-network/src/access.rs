//! Browser-selected acceptance scope. See the unsandboxed navigation ADR.
//! Parse through the HTTP client's WHATWG URL implementation on *every* hop.
use super::NetworkError;

/// Single, explicit loopback origin independent of page sandbox support.
/// The default permits no network access, including loopback. This is
/// narrower than "potentially trustworthy" in Secure Contexts §3.1.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalAccess {
    endpoint: Option<(&'static str, u16)>,
}

impl LocalAccess {
    /// Accept only `http://127.0.0.1:PORT` or `http://localhost:PORT`.
    /// An origin is a single tuple (URL §4.7), never a wildcard or URL prefix.
    ///
    /// # Errors
    /// Returns [`NetworkError::InvalidUrl`] on missing or noncanonical fields.
    pub fn only(origin: &str) -> Result<Self, NetworkError> {
        let url = reqwest::Url::parse(origin).map_err(|_| NetworkError::InvalidUrl)?;
        let host = match url.host_str() {
            Some("127.0.0.1") => "127.0.0.1",
            Some("localhost") => "localhost",
            _ => return Err(NetworkError::InvalidUrl),
        };
        let port = url
            .port_or_known_default()
            .ok_or(NetworkError::InvalidUrl)?;
        if port == 0 || origin != format!("http://{host}:{port}") {
            return Err(NetworkError::InvalidUrl);
        }
        Ok(Self {
            endpoint: Some((host, port)),
        })
    }

    /// Check the initial navigation and final URL before installation (HTML §7.4).
    #[must_use]
    pub fn allows(self, url: &str) -> bool {
        reqwest::Url::parse(url).is_ok_and(|url| self.permits(&url))
    }

    pub(super) fn permits(self, url: &reqwest::Url) -> bool {
        url.scheme() == "http"
            && url.username().is_empty()
            && url.password().is_none()
            && self.endpoint.is_some_and(|(host, port)| {
                url.host_str() == Some(host) && url.port_or_known_default() == Some(port)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Method, NetworkFetcher, Request, ReqwestFetcher, test_loopback};
    use std::{net::TcpListener, time::Duration};

    #[test]
    fn closed_by_default_and_only_accepts_an_explicit_origin() {
        let local = "http://localhost:8472";
        assert!(!LocalAccess::default().allows(local));
        for origin in [
            "",
            "localhost:8472",
            "http://localhost",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.1:8472",
            "https://localhost:8472",
            "http://user@localhost:8472",
            "http://localhost:8472/",
            "http://localhost:8472?q",
            "http://localhost:8472#x",
            "http://localhost.test:8472",
            "http://localhost:8472,http://127.0.0.1:8472",
            "file:///tmp",
            "http://example.test:80",
        ] {
            assert!(LocalAccess::only(origin).is_err(), "{origin}");
        }
        let access = LocalAccess::only(local).unwrap();
        assert!(access.allows("http://LOCALHOST:8472/ok?query#fragment"));
        for other in [
            "http://127.0.0.1:8472/a",
            "https://localhost:8472/",
            "http://localhost:8473/",
            "http://a@localhost:8472",
            "http://:pw@localhost:8472",
            "http://localhost:8472@other.test/",
            "blob:http://localhost:8472/id",
            "http://localhost.:8472/",
            "about:blank",
        ] {
            assert!(!access.allows(other), "{other}");
        }
        assert!(
            LocalAccess::only("http://127.0.0.1:80")
                .unwrap()
                .allows("http://127.0.0.1/path")
        );
    }

    fn request(url: &str) -> Request {
        Request {
            url: url.into(),
            method: Method::Get,
            headers: Vec::new(),
        }
    }

    #[test]
    fn approved_localhost_is_pinned_to_loopback_and_relative_redirects_work() {
        let server = test_loopback::Server::start(2, |n, _| {
            if n == 0 {
                test_loopback::redirect(302, "/done")
            } else {
                test_loopback::respond(200, "OK", &[], b"ok")
            }
        });
        let origin = server.base().replace("127.0.0.1", "localhost");
        let fetcher =
            ReqwestFetcher::local(Duration::from_secs(3), LocalAccess::only(&origin).unwrap())
                .unwrap();
        let response = fetcher.fetch(&request(&origin)).unwrap();
        assert_eq!(response.final_url, format!("{origin}/done"));
        assert_eq!(response.body, b"ok");
        server.join();
    }

    #[test]
    fn first_hop_and_every_redirect_are_checked_before_connect_including_ranges() {
        let next = TcpListener::bind("127.0.0.1:0").unwrap();
        let other = format!("http://{}/other", next.local_addr().unwrap());
        let location = other.clone();
        let count = 2 + usize::from(cfg!(feature = "range"));
        let server = test_loopback::Server::start(count, move |n, _| {
            test_loopback::redirect(302, if n == 0 { "/intermediate" } else { &location })
        });
        let access = LocalAccess::only(server.base()).unwrap();
        let fetcher = ReqwestFetcher::local(Duration::from_secs(2), access).unwrap();
        assert_eq!(
            fetcher.fetch(&request(&other)),
            Err(NetworkError::InvalidUrl)
        );
        assert_eq!(
            fetcher.fetch(&request(server.base())),
            Err(NetworkError::Transport)
        );
        #[cfg(feature = "range")]
        {
            use crate::{RangeError, RangeRequest};
            for (url, expected) in [
                (other.as_str(), NetworkError::InvalidUrl),
                (server.base(), NetworkError::Transport),
            ] {
                let req = RangeRequest {
                    url,
                    offset: 0,
                    length: 1,
                    limit: 128,
                    if_range: None,
                };
                assert_eq!(
                    fetcher.fetch_range(&req, &false.into()),
                    Err(RangeError::Network(expected))
                );
            }
        }
        next.set_nonblocking(true).unwrap();
        assert_eq!(
            next.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        server.join();
    }
}
