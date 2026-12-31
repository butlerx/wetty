//! Visit tokens: making one, and finding the one a request offers.

use http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use http::{HeaderMap, HeaderValue};

use super::error::AuthError;
use crate::random::random_hex;

/// The most `Sec-WebSocket-Protocol` text to read.
const MAX_PROTOCOL_BYTES: usize = 4096;
const WS_TOKEN_PREFIX: &str = "wetty-auth.";

/// 256 random bits, in hex: too many for two visits to ever share a token.
pub(super) fn new_token() -> Result<String, AuthError> {
    random_hex::<32>().map_err(|error| {
        tracing::error!(%error, "couldn't get random bytes for a visit token");
        AuthError::Internal
    })
}

pub(super) fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Rejects duplicate/conflicting credentials rather than selecting whichever
/// header happens to be first. Other WebSocket subprotocols may coexist with
/// one `wetty-auth` offer, but do not themselves carry identity.
pub(super) fn request_token(headers: &HeaderMap) -> Result<String, AuthError> {
    let mut offered = bearer_token(headers)?
        .into_iter()
        .chain(protocol_tokens(headers)?);
    match (offered.next(), offered.next()) {
        (Some(token), None) if valid_token(token) => Ok(token.to_owned()),
        _ => Err(AuthError::Unauthorized),
    }
}

/// The credential in an `Authorization` header, which may only be a Bearer one.
fn bearer_token(headers: &HeaderMap) -> Result<Option<&str>, AuthError> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some(value), None) => value
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
            .map(|(_, token)| Some(token))
            .ok_or(AuthError::Unauthorized),
        _ => Err(AuthError::Unauthorized),
    }
}

/// The credentials among the offered WebSocket subprotocols.
fn protocol_tokens(headers: &HeaderMap) -> Result<Vec<&str>, AuthError> {
    let values = headers.get_all(SEC_WEBSOCKET_PROTOCOL);
    if values.iter().map(HeaderValue::len).sum::<usize>() > MAX_PROTOCOL_BYTES {
        return Err(AuthError::Unauthorized);
    }
    let lists = values
        .iter()
        .map(HeaderValue::to_str)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| AuthError::Unauthorized)?;
    Ok(lists
        .into_iter()
        .flat_map(|list| list.split(','))
        .filter_map(|protocol| protocol.trim().strip_prefix(WS_TOKEN_PREFIX))
        .collect())
}

#[cfg(test)]
mod tests {
    use http::header::COOKIE;

    use super::*;
    use crate::services::auth::testing::bearer;

    #[test]
    fn header_parser_accepts_only_one_unambiguous_issued_token_format() {
        let token = "a".repeat(64);
        assert_eq!(request_token(&bearer(&token)).expect("bearer"), token);
        let mut lower = bearer(&token);
        lower.insert(
            AUTHORIZATION,
            format!("bearer {token}").parse().expect("header"),
        );
        assert!(request_token(&lower).is_ok());
        for value in [
            "Basic abc".to_owned(),
            "Bearer abc".to_owned(),
            format!("Bearer  {token}"),
            format!("Bearer {token} "),
            format!("Bearer {}", "g".repeat(64)),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, value.parse().expect("header"));
            assert_eq!(request_token(&headers), Err(AuthError::Unauthorized));
        }
        let mut headers = bearer(&token);
        headers.append(
            AUTHORIZATION,
            format!("Bearer {token}").parse().expect("header"),
        );
        assert!(request_token(&headers).is_err());
        let mut headers = bearer(&token);
        headers.insert(
            SEC_WEBSOCKET_PROTOCOL,
            format!("wetty-auth.{token}").parse().expect("header"),
        );
        assert!(request_token(&headers).is_err());
        for protocol in [
            format!("wetty-auth.{token}, wetty-auth.{token}"),
            "wetty-auth.invalid".to_owned(),
            "terminal".to_owned(),
            format!("{}wetty-auth.{token}", "x".repeat(4096)),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(SEC_WEBSOCKET_PROTOCOL, protocol.parse().expect("header"));
            assert!(request_token(&headers).is_err());
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            format!("wetty-auth={token}").parse().expect("cookie"),
        );
        assert!(request_token(&headers).is_err());
    }
}
