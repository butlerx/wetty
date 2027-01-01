//! [`Origin`]: a browser origin, as the operator configured it or a browser sent it.

use std::fmt;

/// A canonical HTTP(S) origin: lowercase scheme and host, port only when it
/// isn't the scheme's default. Holds no path, query, credentials or wildcard.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin(String);

/// The value isn't a single HTTP(S) origin.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{0:?} is not an origin: use scheme://host[:port], such as https://wetty.example.com")]
pub struct OriginError(pub String);

impl Origin {
    /// Parses an origin, refusing anything with a path, query, fragment,
    /// credentials, whitespace, wildcard or list in it.
    ///
    /// # Errors
    /// [`OriginError`] when `value` isn't a single HTTP(S) origin.
    pub fn parse(value: &str) -> Result<Self, OriginError> {
        let refuse = || OriginError(value.to_owned());
        // Check the raw text first: URL parsing would quietly drop unsafe parts.
        let (scheme, authority) = value.split_once("://").ok_or_else(refuse)?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        let scheme_ok = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
        let authority_ok = !authority.is_empty()
            && !authority.chars().any(|c| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '\\' | ',' | '@' | '*')
            });
        if !scheme_ok || !authority_ok {
            return Err(refuse());
        }
        let url = url::Url::parse(value).map_err(|_| refuse())?;
        match url.origin() {
            origin @ url::Origin::Tuple(..) => Ok(Self(origin.ascii_serialization())),
            url::Origin::Opaque(_) => Err(refuse()),
        }
    }

    /// The origin of the page at `url`, such as a `Referer`.
    ///
    /// # Errors
    /// [`OriginError`] when `url` isn't an HTTP(S) URL.
    pub fn from_url(url: &str) -> Result<Self, OriginError> {
        url::Url::parse(url)
            .map_err(|_| OriginError(url.to_owned()))
            .and_then(|url| Self::parse(&url.origin().ascii_serialization()))
    }

    /// The `host[:port]` part, as a browser sends it in `Host`.
    #[must_use]
    pub fn authority(&self) -> &str {
        self.0
            .split_once("://")
            .map_or(&self.0, |(_, authority)| authority)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_canonicalised() {
        for (raw, canonical) in [
            ("https://wetty.example.com", "https://wetty.example.com"),
            ("HTTPS://Wetty.Example.com/", "https://wetty.example.com"),
            ("http://localhost:3000", "http://localhost:3000"),
            ("https://example.com:443", "https://example.com"),
            ("http://[::1]:3000", "http://[::1]:3000"),
        ] {
            assert_eq!(
                Origin::parse(raw).map(|o| o.0),
                Ok(canonical.to_owned()),
                "{raw}"
            );
        }
    }

    #[test]
    fn values_that_are_not_a_single_origin_are_refused() {
        for raw in [
            "",
            "example.com",
            "ftp://example.com",
            "https://",
            "https://example.com/path",
            "https://example.com?x=1",
            "https://example.com#x",
            "https://user:pass@example.com",
            "https://*.example.com",
            "https://a.com,https://b.com",
            "https://exa mple.com",
            "https://example.com\\@evil.com",
            "null",
        ] {
            assert!(Origin::parse(raw).is_err(), "{raw:?} should be refused");
        }
    }

    #[test]
    fn a_urls_origin_leaves_out_everything_else() {
        assert_eq!(
            Origin::from_url("http://user:pass@Example.com:80/ssh/bob?x=1#y").map(|o| o.0),
            Ok("http://example.com".to_owned())
        );
        for url in ["", "/ssh/bob", "about:blank", "ftp://example.com/"] {
            assert!(Origin::from_url(url).is_err(), "{url:?}");
        }
    }

    #[test]
    fn authority_is_the_host_and_port() {
        let origin = Origin::parse("http://localhost:3000").expect("valid origin");
        assert_eq!(origin.authority(), "localhost:3000");
    }
}
