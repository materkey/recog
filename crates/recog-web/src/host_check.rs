//! The names this server answers to, checked on every request before any route.
//!
//! The server has no authentication, and a browser decides what a page may read by
//! the page's origin, which is a name: a public page whose DNS name is re-pointed at
//! this machine (DNS rebinding) becomes same-origin with the server. Only the Host
//! the browser sends tells such a request apart. A request is served when its Host
//! is `localhost`, an IP literal (no DNS name stands behind one) or the hostname of
//! an origin in `[web] extra_ws_origins`: whoever opens the web UI under another
//! name already lists that origin there for the live stream. The port is not
//! compared: a name that passes is not the attacker's on any port, and a reverse
//! proxy may publish the UI on another one. A request that names no host at all (no
//! browser sends one) passes, as a WebSocket handshake without an Origin does. A
//! request line in absolute form names a host too, and that name is held to the same
//! rule beside the header.

use std::net::{Ipv4Addr, Ipv6Addr};

use axum::http::{HeaderMap, Uri, header};
use recog_core::url::urlsplit;

/// The body of the 403: what to change, without the name the request asked for.
pub const REFUSAL: &str = "Recog does not answer to this host name. To open the web UI under it, add the origin \
     you open it under (for example https://recog.example.org) to [web] extra_ws_origins in the installation \
     configuration (~/.config/recog/config.toml), then restart the web service (recog service restart frontend). \
     A reverse proxy in front of Recog must pass the browser's Host header on (nginx: proxy_set_header Host $http_host;).\n";

/// A name without the dot of the DNS root: `localhost.` is `localhost`.
fn without_root_dot(name: &str) -> &str {
    name.strip_suffix('.').unwrap_or(name)
}

/// The hostnames of `[web] extra_ws_origins`: the names the web UI is opened under
/// besides the local ones. An origin without a hostname names nothing; the setting
/// is not validated for the WebSocket check either, where such an origin matches
/// no header.
#[must_use]
pub fn allowed_hosts(origins: &[String]) -> Vec<String> {
    origins
        .iter()
        .filter_map(|origin| urlsplit(origin).ok()?.hostname())
        .map(|name| without_root_dot(&name).to_owned())
        .collect()
}

/// A Host value split into its name and its port. An IPv6 literal has colons of its
/// own, so its port starts after the closing bracket.
fn split_port(authority: &str) -> (&str, &str) {
    let literal_end = authority.rfind(']').map_or(0, |end| end + 1);
    match authority[literal_end..].rfind(':') {
        Some(colon) => (&authority[..literal_end + colon], &authority[literal_end + colon + 1..]),
        None => (authority, ""),
    }
}

/// The hostname of a Host value: lowercase, without its port and the root dot, an
/// IPv6 literal in its brackets. `None` when what follows the name is not a port.
fn hostname(authority: &str) -> Option<String> {
    let (name, port) = split_port(authority);
    port.bytes().all(|b| b.is_ascii_digit()).then(|| without_root_dot(name).to_ascii_lowercase())
}

/// `127.0.0.1` or `[::1]`: an address written out, which no DNS answer can re-point.
fn is_ip_literal(name: &str) -> bool {
    match name.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        Some(v6) => v6.parse::<Ipv6Addr>().is_ok(),
        None => name.parse::<Ipv4Addr>().is_ok(),
    }
}

/// Whether `host`, a Host header or a URI authority, is one of this server's names:
/// `localhost`, an IP literal or one of `allowed` (see [`allowed_hosts`]).
#[must_use]
pub fn host_allowed(host: &str, allowed: &[String]) -> bool {
    hostname(host).is_some_and(|name| name == "localhost" || is_ip_literal(&name) || allowed.contains(&name))
}

/// Why a request is refused: duplicate Host headers, or a host that is not one of
/// this server's names, in the Host header or in the authority of the request URI
/// (a request line in absolute form; HTTP/2 sends `:authority` there, with no
/// header). When the two differ HTTP has the URI's decide; here both must pass, so
/// neither can carry a foreign name past the other.
#[must_use]
pub fn host_rejection(headers: &HeaderMap, uri: &Uri, allowed: &[String]) -> Option<String> {
    let hosts: Vec<String> =
        headers.get_all(header::HOST).iter().map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).collect();
    if hosts.len() > 1 {
        return Some("duplicate Host headers".to_owned());
    }
    hosts
        .iter()
        .map(String::as_str)
        .chain(uri.authority().map(|authority| authority.as_str()))
        .find(|host| !host_allowed(host, allowed))
        .map(|host| format!("Host {}", recog_core::py::repr(host)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(origins: &[&str]) -> Vec<String> {
        allowed_hosts(&origins.iter().map(|origin| (*origin).to_owned()).collect::<Vec<_>>())
    }

    fn rejection(host_headers: &[&str], uri: &str, allowed: &[String]) -> Option<String> {
        let mut headers = HeaderMap::new();
        for host in host_headers {
            headers.append(header::HOST, host.parse().unwrap());
        }
        host_rejection(&headers, &uri.parse().unwrap(), allowed)
    }

    #[test]
    fn given_local_names_and_ip_literals_when_checked_then_allowed_on_any_port() {
        for host in [
            "localhost",
            "localhost:9080",
            "LocalHost:9080",
            "localhost.",
            "localhost.:9080",
            "localhost:",
            "127.0.0.1",
            "127.0.0.1:9080",
            "192.0.2.10:9080",
            "0.0.0.0:9080",
            "[::1]",
            "[::1]:9080",
            "[2001:DB8::1]:9080",
        ] {
            assert!(host_allowed(host, &[]), "{host}");
        }
    }

    #[test]
    fn given_dns_names_and_malformed_hosts_when_checked_then_refused() {
        for host in [
            "evil.example",
            "evil.example:9080",
            "localhost.evil.example",
            "evil.localhost",
            "127.0.0.1.evil.example",
            "localhost..",
            "localhost:9080x",
            "localhost:80@evil.example",
            "evil.example:80@localhost",
            "::1",
            "[::1",
            "[::1]evil.example",
            "[evil.example]",
            "[127.0.0.1]",
            "[::1]]:9080",
            "127.1",
            "",
            ":9080",
        ] {
            assert!(!host_allowed(host, &[]), "{host:?}");
        }
    }

    #[test]
    fn given_origin_of_the_web_ui_when_its_host_is_checked_then_allowed_with_any_port_or_none() {
        // given: the origin a reverse proxy publishes the web UI under, as listed for the live stream
        let allowed = hosts(&["https://recog.example.org:9080"]);
        // when / then: the proxy passes the Host through, with or without the port
        for host in ["recog.example.org:9080", "recog.example.org", "Recog.Example.Org.:443"] {
            assert!(host_allowed(host, &allowed), "{host}");
        }
        for host in ["evil.example:9080", "evil.recog.example.org:9080", "recog.example.org.evil.example"] {
            assert!(!host_allowed(host, &allowed), "{host}");
        }
    }

    #[test]
    fn given_origins_of_the_setting_when_collected_then_hostnames_are_normalised_and_the_rest_skipped() {
        // given / when
        let allowed = hosts(&[
            "https://Recog.Example.Org.",
            "http://ui.example.org:8080",
            "null",
            "",
            "https://",
            "https://[::1",
        ]);
        // then: an origin without a hostname stops nothing and names nothing
        assert_eq!(allowed, ["recog.example.org", "ui.example.org"]);
    }

    #[test]
    fn given_one_host_header_when_checked_then_only_a_foreign_name_is_refused_with_its_repr() {
        let allowed = hosts(&["https://recog.example.org"]);
        assert_eq!(rejection(&["localhost:9080"], "/", &allowed), None);
        assert_eq!(rejection(&["recog.example.org"], "/api/meetings", &allowed), None);
        assert_eq!(rejection(&["evil.example:9080"], "/", &allowed), Some("Host 'evil.example:9080'".to_owned()));
        assert_eq!(rejection(&[""], "/", &allowed), Some("Host ''".to_owned()));
    }

    #[test]
    fn given_no_host_header_when_checked_then_the_uri_authority_stands_for_it_and_no_name_at_all_passes() {
        assert_eq!(rejection(&[], "/api/meetings", &[]), None);
        assert_eq!(rejection(&[], "http://127.0.0.1:9080/api/meetings", &[]), None);
        assert_eq!(rejection(&[], "http://evil.example/api/meetings", &[]), Some("Host 'evil.example'".to_owned()));
    }

    #[test]
    fn given_host_header_and_uri_authority_when_either_is_foreign_then_refused() {
        let foreign = Some("Host 'evil.example'".to_owned());
        assert_eq!(rejection(&["localhost"], "http://evil.example/", &[]), foreign);
        assert_eq!(rejection(&["evil.example"], "http://localhost/", &[]), foreign);
        assert_eq!(rejection(&["localhost:9080"], "http://127.0.0.1:9080/api/meetings", &[]), None);
    }

    #[test]
    fn given_two_host_headers_when_checked_then_refused_even_if_both_are_local() {
        let duplicate = Some("duplicate Host headers".to_owned());
        assert_eq!(rejection(&["localhost", "localhost"], "/", &[]), duplicate);
        assert_eq!(rejection(&["localhost", "evil.example"], "/", &[]), duplicate);
    }

    #[test]
    fn given_host_bytes_that_are_not_utf8_when_checked_then_refused() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, axum::http::HeaderValue::from_bytes(b"localhost\xff").unwrap());
        assert!(host_rejection(&headers, &Uri::from_static("/"), &[]).is_some());
    }
}
