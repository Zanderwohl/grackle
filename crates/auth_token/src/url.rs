use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An auth service's address, normalized so two spellings of one service compare equal:
/// `https://host[:port]`, lowercase, no path, query, fragment or user, no default port.
///
/// `http` is accepted only for a loopback host, for running the service locally.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AuthUrl(String);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuthUrlError {
    #[error("not a URL: {0}")]
    Unparsable(String),
    #[error("an auth service URL is https (http only for localhost), not {0}")]
    Scheme(String),
    #[error("an auth service URL has a host")]
    NoHost,
    #[error("an auth service URL is only a scheme, a host and a port, with no user, path, query or fragment")]
    Extra,
}

impl AuthUrl {
    pub fn parse(text: &str) -> Result<Self, AuthUrlError> {
        let url = url::Url::parse(text.trim()).map_err(|error| AuthUrlError::Unparsable(error.to_string()))?;
        let host = url.host().ok_or(AuthUrlError::NoHost)?;
        let loopback = match &host {
            url::Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
            url::Host::Ipv4(address) => address.is_loopback(),
            url::Host::Ipv6(address) => address.is_loopback(),
        };
        match url.scheme() {
            "https" => {}
            "http" if loopback => {}
            other => return Err(AuthUrlError::Scheme(other.to_string())),
        }
        let extra = !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some();
        if extra {
            return Err(AuthUrlError::Extra);
        }
        // `Url` has already lowercased the host and dropped a default port.
        let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
        Ok(AuthUrl(format!("{}://{host}{port}", url.scheme())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Where a service publishes its signing keys.
    pub fn jwks(&self) -> String {
        format!("{}/.well-known/jwks.json", self.0)
    }

    /// `path` starts with `/`.
    pub fn join(&self, path: &str) -> String {
        format!("{}{path}", self.0)
    }
}

impl fmt::Display for AuthUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::str::FromStr for AuthUrl {
    type Err = AuthUrlError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        AuthUrl::parse(text)
    }
}

impl Serialize for AuthUrl {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for AuthUrl {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        AuthUrl::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_of_one_service_compare_equal() {
        let plain = AuthUrl::parse("https://accounts.dev.grackle.pikaia.space").unwrap();
        for spelling in ["https://ACCOUNTS.dev.grackle.pikaia.space/", "  https://accounts.dev.grackle.pikaia.space:443 ", "HTTPS://accounts.dev.grackle.pikaia.space"] {
            assert_eq!(AuthUrl::parse(spelling).unwrap(), plain, "{spelling}");
        }
        assert_eq!(plain.as_str(), "https://accounts.dev.grackle.pikaia.space");
        assert_eq!(plain.jwks(), "https://accounts.dev.grackle.pikaia.space/.well-known/jwks.json");
    }

    #[test]
    fn a_port_other_than_the_default_is_kept() {
        assert_eq!(AuthUrl::parse("https://example.org:8443/").unwrap().as_str(), "https://example.org:8443");
        assert_eq!(AuthUrl::parse("http://127.0.0.1:8080").unwrap().as_str(), "http://127.0.0.1:8080");
        assert_eq!(AuthUrl::parse("http://[::1]:8080").unwrap().as_str(), "http://[::1]:8080");
    }

    #[test]
    fn plain_http_is_only_for_loopback() {
        assert!(AuthUrl::parse("http://localhost:8080").is_ok());
        assert!(matches!(AuthUrl::parse("http://example.org"), Err(AuthUrlError::Scheme(_))));
        assert!(matches!(AuthUrl::parse("ftp://localhost"), Err(AuthUrlError::Scheme(_))));
    }

    #[test]
    fn anything_past_the_host_is_refused() {
        for text in ["https://example.org/auth", "https://example.org/?a=b", "https://example.org/#x", "https://me@example.org"] {
            assert_eq!(AuthUrl::parse(text), Err(AuthUrlError::Extra), "{text}");
        }
        assert!(matches!(AuthUrl::parse("example.org"), Err(AuthUrlError::Unparsable(_))));
    }
}
