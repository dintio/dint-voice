//! Strict parser for `dint://` deep links (docs/plan/03-tauri-network.md, "Deep Linking").
//!
//! Only a fixed allowlist of routes is accepted; unknown hosts, paths and query parameters,
//! duplicate parameters, oversized values, credentials, ports and fragments are rejected.
//! Errors never echo the input, and secrets (pairing codes, OAuth codes/state) are wrapped in
//! [`Secret`], whose `Debug` is redacted. Use [`DeepLink::redacted`] for logging.
//!
//! | Link | Variant |
//! |---|---|
//! | `dint://pair?node=…&code=…[&relay=https://…][&addr=ip:port,…][&name=…]` | [`DeepLink::Pair`] |
//! | `dint://open/meeting/<uuidv7>` · `dint://open/dictation/<uuidv7>` | [`DeepLink::Open`] |
//! | `dint://record/start?mode=dictation\|meeting` | [`DeepLink::RecordStart`] (needs confirmation) |
//! | `dint://record/stop` | [`DeepLink::RecordStop`] |
//! | `dint://oauth/callback?state=…&code=…` | [`DeepLink::OAuthCallback`] |

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;

use url::Url;
use uuid::Uuid;

use crate::protocol::{ItemKind, RecordMode};

/// URL scheme.
pub const SCHEME: &str = "dint";
/// Longest accepted link, in bytes.
pub const MAX_LINK_LEN: usize = 2048;
/// Longest accepted (decoded) parameter value, in bytes.
pub const MAX_PARAM_LEN: usize = 512;
/// Longest device name, in characters.
pub const MAX_NAME_CHARS: usize = 64;
/// Most LAN addresses in a pairing link.
pub const MAX_ADDRS: usize = 8;

/// Why a link was rejected. Messages never contain the link itself.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    /// Longer than [`MAX_LINK_LEN`].
    #[error("link is too long")]
    TooLong,
    /// Not a syntactically valid URL, or contains whitespace/control characters.
    #[error("link is malformed")]
    Malformed,
    /// Scheme is not `dint`.
    #[error("unsupported link scheme")]
    Scheme,
    /// Contains user info, a port or a fragment.
    #[error("link contains unsupported URL parts")]
    UnsupportedParts,
    /// Route not in the allowlist.
    #[error("unknown link route")]
    UnknownRoute,
    /// Parameter not allowed for this route.
    #[error("unknown parameter `{0}`")]
    UnknownParam(String),
    /// Parameter given twice.
    #[error("duplicate parameter `{0}`")]
    DuplicateParam(&'static str),
    /// Required parameter missing.
    #[error("missing parameter `{0}`")]
    MissingParam(&'static str),
    /// Parameter value has the wrong shape or length.
    #[error("invalid value for `{0}`")]
    InvalidParam(&'static str),
}

/// A secret string (pairing code, OAuth code or state). `Debug` prints `***`.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret value. Never log it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Contents of a `dint://pair` link (PLAN §7.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairLink {
    /// Public key / node id of the hub or server.
    pub node: String,
    /// Relay URL (https).
    pub relay: Option<Url>,
    /// LAN addresses.
    pub addrs: Vec<SocketAddr>,
    /// One-time pairing secret.
    pub code: Secret,
    /// Device name to show in the confirmation screen.
    pub name: Option<String>,
}

/// A validated `dint://` link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLink {
    /// Pair with a hub or Dint Server; always followed by the confirmation screen.
    Pair(PairLink),
    /// Open the main window on a meeting or dictation.
    Open {
        /// Meeting or dictation.
        kind: ItemKind,
        /// Item id (UUIDv7).
        id: Uuid,
    },
    /// Start a recording; the app must ask the user first.
    RecordStart {
        /// Dictation or meeting.
        mode: RecordMode,
    },
    /// Stop the running recording.
    RecordStop,
    /// OAuth / OIDC redirect.
    OAuthCallback {
        /// `state` parameter (must be checked against the pending flow).
        state: Secret,
        /// Authorization code.
        code: Secret,
    },
}

impl DeepLink {
    /// Parses and validates a link. Nothing is ever executed "best effort".
    pub fn parse(input: &str) -> Result<Self, LinkError> {
        if input.len() > MAX_LINK_LEN {
            return Err(LinkError::TooLong);
        }
        if input.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(LinkError::Malformed);
        }
        let prefix = input.get(..7).ok_or(LinkError::Malformed)?;
        if !prefix.eq_ignore_ascii_case("dint://") {
            return Err(if input.contains(':') { LinkError::Scheme } else { LinkError::Malformed });
        }
        let url = Url::parse(input).map_err(|_| LinkError::Malformed)?;
        if url.scheme() != SCHEME {
            return Err(LinkError::Scheme);
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || url.fragment().is_some()
        {
            return Err(LinkError::UnsupportedParts);
        }
        let host = url.host_str().ok_or(LinkError::UnknownRoute)?;
        let path = url.path();
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if path.contains("//") {
            return Err(LinkError::UnknownRoute);
        }
        match (host, segments.as_slice()) {
            ("pair", []) => parse_pair(&url),
            ("open", [kind, id]) => {
                let kind = match *kind {
                    "meeting" => ItemKind::Meeting,
                    "dictation" => ItemKind::Dictation,
                    _ => return Err(LinkError::UnknownRoute),
                };
                no_query(&url)?;
                Ok(Self::Open { kind, id: parse_uuid_v7(id)? })
            }
            ("record", ["start"]) => {
                let mut q = Query::new(&url, &["mode"])?;
                let mode = match q.required("mode")?.as_str() {
                    "dictation" => RecordMode::Dictation,
                    "meeting" => RecordMode::Meeting,
                    _ => return Err(LinkError::InvalidParam("mode")),
                };
                Ok(Self::RecordStart { mode })
            }
            ("record", ["stop"]) => {
                no_query(&url)?;
                Ok(Self::RecordStop)
            }
            ("oauth", ["callback"]) => {
                let mut q = Query::new(&url, &["state", "code"])?;
                let state = q.required("state")?;
                let code = q.required("code")?;
                if !is_token(&state, 8) {
                    return Err(LinkError::InvalidParam("state"));
                }
                if !is_printable_ascii(&code) {
                    return Err(LinkError::InvalidParam("code"));
                }
                Ok(Self::OAuthCallback { state: Secret(state), code: Secret(code) })
            }
            _ => Err(LinkError::UnknownRoute),
        }
    }

    /// True when the app must show a confirmation before acting (pairing, starting a recording).
    pub fn requires_confirmation(&self) -> bool {
        matches!(self, Self::Pair(_) | Self::RecordStart { .. })
    }

    /// Route name without parameters, e.g. `record/start`.
    pub fn route(&self) -> &'static str {
        match self {
            Self::Pair(_) => "pair",
            Self::Open { kind: ItemKind::Meeting, .. } => "open/meeting",
            Self::Open { kind: ItemKind::Dictation, .. } => "open/dictation",
            Self::RecordStart { .. } => "record/start",
            Self::RecordStop => "record/stop",
            Self::OAuthCallback { .. } => "oauth/callback",
        }
    }

    /// A `Display` that hides secrets; safe for logs.
    pub fn redacted(&self) -> Redacted<'_> {
        Redacted(self)
    }

    /// Builds the canonical link (including secrets), e.g. for a QR code.
    /// `DeepLink::parse(&link.to_url_string())` returns an equal link.
    pub fn to_url_string(&self) -> String {
        self.render(false)
    }

    fn render(&self, redact: bool) -> String {
        let secret = |s: &Secret| if redact { "***".to_owned() } else { s.0.clone() };
        let query = |pairs: &[(&str, String)]| {
            let mut ser = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in pairs {
                ser.append_pair(k, v);
            }
            ser.finish()
        };
        match self {
            Self::Pair(p) => {
                let mut pairs = vec![("node", p.node.clone())];
                if let Some(relay) = &p.relay {
                    pairs.push(("relay", relay.to_string()));
                }
                if !p.addrs.is_empty() {
                    let addrs: Vec<String> = p.addrs.iter().map(ToString::to_string).collect();
                    pairs.push(("addr", addrs.join(",")));
                }
                pairs.push(("code", secret(&p.code)));
                if let Some(name) = &p.name {
                    pairs.push(("name", name.clone()));
                }
                format!("dint://pair?{}", query(&pairs))
            }
            Self::Open { id, .. } => format!("dint://{}/{}", self.route(), id.hyphenated()),
            Self::RecordStart { mode } => format!("dint://record/start?mode={mode}"),
            Self::RecordStop => "dint://record/stop".to_owned(),
            Self::OAuthCallback { state, code } => format!(
                "dint://oauth/callback?{}",
                query(&[("state", secret(state)), ("code", secret(code))])
            ),
        }
    }
}

/// Log-safe rendering of a [`DeepLink`] (secrets replaced with `***`).
pub struct Redacted<'a>(&'a DeepLink);

impl fmt::Display for Redacted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.render(true))
    }
}

fn parse_pair(url: &Url) -> Result<DeepLink, LinkError> {
    let mut q = Query::new(url, &["node", "relay", "addr", "code", "name"])?;
    let node = q.required("node")?;
    if !(16..=128).contains(&node.len()) || !node.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(LinkError::InvalidParam("node"));
    }
    let code = q.required("code")?;
    if !is_token(&code, 6) {
        return Err(LinkError::InvalidParam("code"));
    }
    let relay = match q.optional("relay") {
        None => None,
        Some(r) => {
            let relay = Url::parse(&r).map_err(|_| LinkError::InvalidParam("relay"))?;
            if relay.scheme() != "https"
                || relay.host_str().is_none()
                || !relay.username().is_empty()
                || relay.password().is_some()
                || relay.fragment().is_some()
            {
                return Err(LinkError::InvalidParam("relay"));
            }
            Some(relay)
        }
    };
    let addrs = match q.optional("addr") {
        None => Vec::new(),
        Some(a) => {
            let addrs = a
                .split(',')
                .map(|s| s.parse::<SocketAddr>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| LinkError::InvalidParam("addr"))?;
            if addrs.is_empty() || addrs.len() > MAX_ADDRS {
                return Err(LinkError::InvalidParam("addr"));
            }
            addrs
        }
    };
    let name = match q.optional("name") {
        None => None,
        Some(n) => {
            let trimmed = n.trim();
            if trimmed.is_empty()
                || trimmed.chars().count() > MAX_NAME_CHARS
                || trimmed.chars().any(char::is_control)
            {
                return Err(LinkError::InvalidParam("name"));
            }
            Some(trimmed.to_owned())
        }
    };
    Ok(DeepLink::Pair(PairLink { node, relay, addrs, code: Secret(code), name }))
}

/// Decoded query parameters, checked against an allowlist; each parameter at most once.
struct Query(HashMap<&'static str, String>);

impl Query {
    fn new(url: &Url, allowed: &[&'static str]) -> Result<Self, LinkError> {
        let mut map = HashMap::new();
        let Some(raw) = url.query() else { return Ok(Self(map)) };
        if raw.is_empty() {
            return Ok(Self(map));
        }
        for (key, value) in url.query_pairs() {
            let Some(&name) = allowed.iter().find(|a| **a == key) else {
                return Err(LinkError::UnknownParam(truncate_key(&key)));
            };
            if value.len() > MAX_PARAM_LEN || value.chars().any(char::is_control) {
                return Err(LinkError::InvalidParam(name));
            }
            if map.insert(name, value.into_owned()).is_some() {
                return Err(LinkError::DuplicateParam(name));
            }
        }
        Ok(Self(map))
    }

    fn required(&mut self, name: &'static str) -> Result<String, LinkError> {
        match self.0.remove(name) {
            Some(v) if !v.is_empty() => Ok(v),
            Some(_) => Err(LinkError::InvalidParam(name)),
            None => Err(LinkError::MissingParam(name)),
        }
    }

    fn optional(&mut self, name: &'static str) -> Option<String> {
        self.0.remove(name)
    }
}

/// Parameter names are echoed in errors; keep them short and printable.
fn truncate_key(key: &str) -> String {
    key.chars().filter(|c| c.is_ascii_graphic()).take(32).collect()
}

fn no_query(url: &Url) -> Result<(), LinkError> {
    match url.query() {
        None | Some("") => Ok(()),
        Some(_) => Err(url
            .query_pairs()
            .next()
            .map(|(k, _)| LinkError::UnknownParam(truncate_key(&k)))
            .unwrap_or(LinkError::UnknownRoute)),
    }
}

fn parse_uuid_v7(s: &str) -> Result<Uuid, LinkError> {
    // Only the hyphenated form; no braces, URNs or simple form.
    if s.len() != 36 {
        return Err(LinkError::InvalidParam("id"));
    }
    let id = Uuid::try_parse(s).map_err(|_| LinkError::InvalidParam("id"))?;
    if id.get_version_num() != 7 {
        return Err(LinkError::InvalidParam("id"));
    }
    Ok(id)
}

/// `[A-Za-z0-9_-]`, between `min` and [`MAX_PARAM_LEN`] bytes.
fn is_token(s: &str, min: usize) -> bool {
    (min..=MAX_PARAM_LEN).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_printable_ascii(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NODE: &str = "k51qzi5uqu5dlvj2baxnqndepeb86cbk3ng7n3i46uzyxzyqj2xjonzllnv0v8";

    fn v7() -> Uuid {
        Uuid::now_v7()
    }

    #[test]
    fn pair_full() {
        let link = format!(
            "dint://pair?node={NODE}&relay=https%3A%2F%2Frelay.dint.io%2F&addr=192.168.1.5:4433,[fe80::1]:4433&code=s3cr3t-c0de&name=Bart%27s%20Mac"
        );
        let DeepLink::Pair(p) = DeepLink::parse(&link).unwrap() else { panic!() };
        assert_eq!(p.node, NODE);
        assert_eq!(p.relay.unwrap().as_str(), "https://relay.dint.io/");
        assert_eq!(p.addrs.len(), 2);
        assert_eq!(p.code.expose(), "s3cr3t-c0de");
        assert_eq!(p.name.as_deref(), Some("Bart's Mac"));
    }

    #[test]
    fn pair_minimal_and_requires_confirmation() {
        let link = DeepLink::parse(&format!("dint://pair?node={NODE}&code=abcdef")).unwrap();
        assert!(link.requires_confirmation());
        assert_eq!(link.route(), "pair");
        // A trailing slash on the host is fine.
        assert!(DeepLink::parse(&format!("dint://pair/?node={NODE}&code=abcdef")).is_ok());
    }

    #[test]
    fn pair_rejections() {
        let base = format!("node={NODE}&code=abcdef");
        let cases = [
            ("dint://pair?code=abcdef".to_owned(), LinkError::MissingParam("node")),
            (format!("dint://pair?node={NODE}"), LinkError::MissingParam("code")),
            (format!("dint://pair?{base}&code=abcdef"), LinkError::DuplicateParam("code")),
            (format!("dint://pair?{base}&evil=1"), LinkError::UnknownParam("evil".into())),
            ("dint://pair?node=short&code=abcdef".to_owned(), LinkError::InvalidParam("node")),
            (format!("dint://pair?node={NODE}&code=abc"), LinkError::InvalidParam("code")),
            (format!("dint://pair?node={NODE}&code=ab%20cdef"), LinkError::InvalidParam("code")),
            (format!("dint://pair?node={NODE}&code=ab%2Fcdef"), LinkError::InvalidParam("code")),
            (format!("dint://pair?{base}&relay=http://relay"), LinkError::InvalidParam("relay")),
            (format!("dint://pair?{base}&relay=javascript:alert(1)"), LinkError::InvalidParam("relay")),
            (format!("dint://pair?{base}&addr=nope"), LinkError::InvalidParam("addr")),
            (format!("dint://pair?{base}&addr="), LinkError::InvalidParam("addr")),
            (format!("dint://pair?{base}&name=%00x"), LinkError::InvalidParam("name")),
            (format!("dint://pair?{base}&name={}", "x".repeat(65)), LinkError::InvalidParam("name")),
            (format!("dint://pair?{base}&code=&code=x"), LinkError::DuplicateParam("code")),
            (format!("dint://pair/x?{base}"), LinkError::UnknownRoute),
        ];
        for (link, want) in cases {
            assert_eq!(DeepLink::parse(&link), Err(want), "{link}");
        }
        let many: Vec<String> = (0..9).map(|i| format!("10.0.0.{i}:1")).collect();
        assert_eq!(
            DeepLink::parse(&format!("dint://pair?{base}&addr={}", many.join(","))),
            Err(LinkError::InvalidParam("addr"))
        );
    }

    #[test]
    fn open_routes() {
        let id = v7();
        assert_eq!(
            DeepLink::parse(&format!("dint://open/meeting/{id}")).unwrap(),
            DeepLink::Open { kind: ItemKind::Meeting, id }
        );
        let link = DeepLink::parse(&format!("dint://open/dictation/{id}/")).unwrap();
        assert_eq!(link, DeepLink::Open { kind: ItemKind::Dictation, id });
        assert!(!link.requires_confirmation());
        for bad in [
            format!("dint://open/meeting/{}", Uuid::from_u128(0x0190a5a0_0000_4000_8000_000000000001)),
            format!("dint://open/meeting/{}", id.simple()),
            format!("dint://open/meeting/{{{id}}}"),
            "dint://open/meeting/not-a-uuid".to_owned(),
        ] {
            assert_eq!(DeepLink::parse(&bad), Err(LinkError::InvalidParam("id")), "{bad}");
        }
        for bad in [
            format!("dint://open/settings/{id}"),
            "dint://open/meeting".to_owned(),
            format!("dint://open/meeting/{id}/extra"),
            format!("dint://open//meeting/{id}"),
            format!("dint://open/meeting/../{id}"),
        ] {
            assert_eq!(DeepLink::parse(&bad), Err(LinkError::UnknownRoute), "{bad}");
        }
        assert_eq!(
            DeepLink::parse(&format!("dint://open/meeting/{id}?x=1")),
            Err(LinkError::UnknownParam("x".into()))
        );
    }

    #[test]
    fn record_routes() {
        let link = DeepLink::parse("dint://record/start?mode=meeting").unwrap();
        assert_eq!(link, DeepLink::RecordStart { mode: RecordMode::Meeting });
        assert!(link.requires_confirmation());
        assert_eq!(
            DeepLink::parse("dint://record/start?mode=dictation").unwrap(),
            DeepLink::RecordStart { mode: RecordMode::Dictation }
        );
        assert_eq!(DeepLink::parse("dint://record/start"), Err(LinkError::MissingParam("mode")));
        assert_eq!(DeepLink::parse("dint://record/start?mode=Meeting"), Err(LinkError::InvalidParam("mode")));
        let stop = DeepLink::parse("dint://record/stop").unwrap();
        assert_eq!(stop, DeepLink::RecordStop);
        assert!(!stop.requires_confirmation());
        assert_eq!(DeepLink::parse("dint://record/stop?now=1"), Err(LinkError::UnknownParam("now".into())));
        assert_eq!(DeepLink::parse("dint://record/pause"), Err(LinkError::UnknownRoute));
    }

    #[test]
    fn oauth_callback() {
        let link = DeepLink::parse("dint://oauth/callback?state=abcdefgh12&code=4/0Ab-x.y~z").unwrap();
        let DeepLink::OAuthCallback { state, code } = &link else { panic!() };
        assert_eq!(state.expose(), "abcdefgh12");
        assert_eq!(code.expose(), "4/0Ab-x.y~z");
        assert_eq!(DeepLink::parse("dint://oauth/callback?code=x"), Err(LinkError::MissingParam("state")));
        assert_eq!(
            DeepLink::parse("dint://oauth/callback?state=short&code=x"),
            Err(LinkError::InvalidParam("state"))
        );
        assert_eq!(
            DeepLink::parse("dint://oauth/callback?state=abcdefgh12&code="),
            Err(LinkError::InvalidParam("code"))
        );
        assert_eq!(
            DeepLink::parse("dint://oauth/callback?state=abcdefgh12&code=x&error=y"),
            Err(LinkError::UnknownParam("error".into()))
        );
    }

    #[test]
    fn scheme_and_url_parts() {
        let cases = [
            ("https://dint.io/pair", LinkError::Scheme),
            ("file:///etc/passwd", LinkError::Scheme),
            ("javascript:alert(1)", LinkError::Scheme),
            ("dint:record/stop", LinkError::Scheme),
            ("", LinkError::Malformed),
            ("dint", LinkError::Malformed),
            ("dint://record/stop ", LinkError::Malformed),
            ("dint://record/stop\n", LinkError::Malformed),
            ("dint://user@record/stop", LinkError::UnsupportedParts),
            ("dint://record:80/stop", LinkError::UnsupportedParts),
            ("dint://record/stop#x", LinkError::UnsupportedParts),
            ("dint://settings", LinkError::UnknownRoute),
            ("dint://plugin/io.x/y", LinkError::UnknownRoute),
            ("dint:///record/stop", LinkError::UnknownRoute),
            ("dint://RECORD/stop", LinkError::UnknownRoute),
        ];
        for (link, want) in cases {
            assert_eq!(DeepLink::parse(link), Err(want), "{link:?}");
        }
        // Uppercase scheme is normalised by the URL parser.
        assert_eq!(DeepLink::parse("DINT://record/stop"), Ok(DeepLink::RecordStop));
    }

    #[test]
    fn oversized_input() {
        let long = format!("dint://record/start?mode=meeting&{}", "a".repeat(MAX_LINK_LEN));
        assert_eq!(DeepLink::parse(&long), Err(LinkError::TooLong));
        let big_value = format!("dint://oauth/callback?state={}&code=x", "a".repeat(MAX_PARAM_LEN + 1));
        assert_eq!(DeepLink::parse(&big_value), Err(LinkError::InvalidParam("state")));
    }

    #[test]
    fn weird_input_never_panics() {
        let samples = [
            "dint://%",
            "dint://pair?%ff%fe=1",
            "dint://pair?node=%ff&code=%c3%28",
            "dint://[::1]/x",
            "dint://pair?&&&",
            "dint://pair?=",
            "dint://é/ü",
            "dint://open/meeting/%2e%2e",
            "dint://\u{202e}",
        ];
        for s in samples {
            assert!(DeepLink::parse(s).is_err(), "{s}");
        }
        // Arbitrary byte soup (deterministic pseudo-random).
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..2000 {
            let mut s = String::from("dint://");
            for _ in 0..(x % 40) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                s.push(b"pair?=&code%/:ab0-_.#@[]"[(x % 24) as usize] as char);
            }
            let _ = DeepLink::parse(&s);
        }
    }

    #[test]
    fn redaction_hides_secrets() {
        let link = DeepLink::parse(&format!("dint://pair?node={NODE}&code=topsecret&name=Mac")).unwrap();
        let shown = link.redacted().to_string();
        assert!(!shown.contains("topsecret"), "{shown}");
        assert!(shown.contains("code=***"), "{shown}");
        assert!(!format!("{link:?}").contains("topsecret"));

        let link = DeepLink::parse("dint://oauth/callback?state=statestate&code=authcode").unwrap();
        let shown = link.redacted().to_string();
        assert!(!shown.contains("statestate") && !shown.contains("authcode"), "{shown}");
        assert!(!format!("{link:?}").contains("authcode"));
    }

    #[test]
    fn canonical_url_roundtrips() {
        let links = [
            format!(
                "dint://pair?node={NODE}&relay=https://relay.dint.io/&addr=10.0.0.2:1,[::1]:2&code=abcdefg&name=Bart%20Mac"
            ),
            format!("dint://open/meeting/{}", v7()),
            "dint://record/start?mode=dictation".to_owned(),
            "dint://record/stop".to_owned(),
            "dint://oauth/callback?state=abcdefgh&code=a%2Fb".to_owned(),
        ];
        for s in links {
            let link = DeepLink::parse(&s).unwrap();
            assert_eq!(DeepLink::parse(&link.to_url_string()).unwrap(), link, "{s}");
        }
    }
}
