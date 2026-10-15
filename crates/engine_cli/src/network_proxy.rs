//! A loopback upstream for an explicitly configured same-host HTTPS proxy.
//! Forwarded headers are trusted only with the separate bridge credential.
use crate::{CliError, network::failure};
use serde::Deserialize;
use tiny_http::Request;
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyTransport {
    pub origin: String,
    pub bridge_token: String,
}
impl ProxyTransport {
    pub fn validate(&self) -> Result<(), CliError> {
        let authority = self
            .origin
            .strip_prefix("https://")
            .ok_or_else(|| failure("Proxy origin must use HTTPS"))?;
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, None), |(h, p)| (h, Some(p)));
        if self.origin.len() > 256
            || host.is_empty()
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || label.len() > 63
                    || !label
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
            || port.is_some_and(|p| p.parse::<u16>().ok().is_none_or(|p| p == 0))
            || self.bridge_token.len() != 64
            || !self
                .bridge_token
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return Err(failure(
                "Proxy requires an exact lowercase HTTPS DNS origin and a 64-character lowercase hex bridge token",
            ));
        }
        Ok(())
    }
    pub fn check(&self, request: &Request) -> Result<(), CliError> {
        if !request.remote_addr().is_some_and(|a| a.ip().is_loopback())
            || unique(request, "Host")? != self.origin.strip_prefix("https://")
            || unique(request, "X-Forwarded-Proto")? != Some("https")
            || !constant_equal(
                unique(request, "X-Engine-Proxy-Token")?.unwrap_or(""),
                &self.bridge_token,
            )
        {
            return Err(failure("Untrusted HTTPS proxy request"));
        }
        let origin = unique(request, "Origin")?;
        if origin.is_some_and(|v| v != self.origin)
            || (request.method().as_str() == "POST" && origin.is_none())
        {
            return Err(failure("Unexpected or missing HTTPS Origin"));
        }
        Ok(())
    }
}
pub(super) fn unique<'a>(request: &'a Request, name: &str) -> Result<Option<&'a str>, CliError> {
    let mut headers = request
        .headers()
        .iter()
        .filter(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name));
    let first = headers.next().map(|h| h.value.as_str());
    if headers.next().is_some() {
        return Err(failure("Duplicate transport identity header"));
    }
    Ok(first)
}
fn constant_equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0, |bits, (a, b)| bits | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origin_and_bridge_configuration_are_exact_and_bounded() {
        let mut config = ProxyTransport {
            origin: "https://game.example:8443".into(),
            bridge_token: "a".repeat(64),
        };
        config.validate().unwrap();
        for origin in [
            "http://game.example",
            "https://game.example/",
            "https://user@game.example",
            "https://game.example?x=1",
            "https://GAME.example",
            "https://game.example:0",
            "https://game.example:65536",
            "https://game..example",
        ] {
            config.origin = origin.into();
            assert!(config.validate().is_err(), "{origin}");
        }
        config.origin = "https://game.example".into();
        config.bridge_token = "a".repeat(63);
        assert!(config.validate().is_err());
        config.bridge_token = "Z".repeat(64);
        assert!(config.validate().is_err());
    }
}
