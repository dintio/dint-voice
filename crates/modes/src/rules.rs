use serde::{Deserialize, Serialize};

/// The focused application, as known when dictation starts.
/// Mirrors `dint_plugin::TargetApp` without depending on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetInfo<'a> {
    /// Bundle id (macOS), executable name or path (Windows), desktop file id (Linux).
    pub app_id: &'a str,
    /// Website host when the app is a browser, if known.
    pub url_host: Option<&'a str>,
    pub window_title: Option<&'a str>,
}

impl<'a> TargetInfo<'a> {
    pub fn app(app_id: &'a str) -> Self {
        Self { app_id, ..Self::default() }
    }

    pub fn browser(app_id: &'a str, url_host: &'a str) -> Self {
        Self { app_id, url_host: Some(url_host), window_title: None }
    }
}

/// What a rule matches on. Patterns are case-insensitive globs with `*`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum AppMatch {
    /// macOS bundle id or Linux desktop file id, e.g. `com.apple.mail`, `com.jetbrains.*`.
    BundleId(String),
    /// Windows executable name, e.g. `outlook.exe` (a full path matches on its file name;
    /// `.exe` is optional in the pattern).
    Exe(String),
    /// Website host, e.g. `chatgpt.com`, `*.slack.com` (`*.x.com` also matches `x.com`; `www.` is ignored).
    UrlHost(String),
    /// Window title, e.g. `*Jira*`.
    WindowTitle(String),
}

impl AppMatch {
    /// Order of precedence: url host before app id before window title (06-voice).
    fn rank(&self) -> u8 {
        match self {
            Self::UrlHost(_) => 0,
            Self::BundleId(_) | Self::Exe(_) => 1,
            Self::WindowTitle(_) => 2,
        }
    }

    fn pattern(&self) -> &str {
        match self {
            Self::BundleId(p) | Self::Exe(p) | Self::UrlHost(p) | Self::WindowTitle(p) => p,
        }
    }

    pub fn matches(&self, t: &TargetInfo<'_>) -> bool {
        match self {
            Self::BundleId(p) => glob(p, t.app_id),
            Self::Exe(p) => {
                let name = t.app_id.rsplit(['/', '\\']).next().unwrap_or(t.app_id);
                let strip = |s: &str| {
                    let lower = s.to_ascii_lowercase();
                    lower.strip_suffix(".exe").map(str::to_owned).unwrap_or(lower)
                };
                glob(&strip(p), &strip(name))
            }
            Self::UrlHost(p) => {
                let Some(host) = t.url_host else { return false };
                let host = host.trim_end_matches('.');
                let host = host.strip_prefix("www.").unwrap_or(host);
                let p = p.strip_prefix("www.").unwrap_or(p);
                glob(p, host) || p.strip_prefix("*.").is_some_and(|bare| glob(bare, host))
            }
            Self::WindowTitle(p) => t.window_title.is_some_and(|w| glob(p, w)),
        }
    }
}

/// `pattern → mode` for automatic mode selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AppRule {
    #[serde(flatten)]
    pub when: AppMatch,
    /// Voice mode id.
    pub mode: String,
}

impl AppRule {
    pub fn new(when: AppMatch, mode: &str) -> Self {
        Self { when, mode: mode.into() }
    }
}

/// Why a mode was chosen (shown in the overlay / logs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Picked by hand in the overlay, tray or `shortcuts.mode_cycle`.
    Override,
    /// Matched rule at this index of the rule list.
    Rule(usize),
    /// No rule matched: last used / `modes.default`.
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice<'a> {
    pub mode: &'a str,
    pub reason: Reason,
}

/// Pick a mode id: `override_mode` wins; otherwise the best matching rule
/// (url host, then app id, then window title; within a kind the most specific
/// pattern, then list order); otherwise `fallback` (last used or `modes.default`).
pub fn select_mode<'a>(
    target: Option<&TargetInfo<'_>>,
    rules: &'a [AppRule],
    override_mode: Option<&'a str>,
    fallback: &'a str,
) -> Choice<'a> {
    if let Some(m) = override_mode {
        return Choice { mode: m, reason: Reason::Override };
    }
    let best = target.and_then(|t| {
        rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.when.matches(t))
            .min_by_key(|(i, r)| (r.when.rank(), std::cmp::Reverse(specificity(r.when.pattern())), *i))
    });
    match best {
        Some((i, r)) => Choice { mode: &r.mode, reason: Reason::Rule(i) },
        None => Choice { mode: fallback, reason: Reason::Default },
    }
}

/// Literal characters in a pattern; exact patterns beat wildcards.
fn specificity(p: &str) -> usize {
    let literal = p.chars().filter(|&c| c != '*').count();
    if p.contains('*') { literal } else { literal + 1000 }
}

/// Case-insensitive glob with `*` (any run of characters, including empty).
pub fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matching() {
        assert!(glob("com.jetbrains.*", "com.jetbrains.intellij"));
        assert!(glob("*", ""));
        assert!(glob("*jira*", "PROJ-1 - Jira"));
        assert!(glob("a*b*c", "aXXbYYc"));
        assert!(!glob("a*b*c", "aXXbYY"));
        assert!(!glob("com.apple.mail", "com.apple.mailx"));
        assert!(glob("COM.Apple.Mail", "com.apple.mail"));
    }

    #[test]
    fn exe_and_host_matching() {
        let exe = AppMatch::Exe("outlook".into());
        assert!(exe.matches(&TargetInfo::app(r"C:\Program Files\Microsoft Office\OUTLOOK.EXE")));
        assert!(AppMatch::Exe("Code.exe".into()).matches(&TargetInfo::app("code.exe")));
        assert!(!exe.matches(&TargetInfo::app("outlook-helper.exe")));

        let host = AppMatch::UrlHost("*.slack.com".into());
        assert!(host.matches(&TargetInfo::browser("com.google.Chrome", "app.slack.com")));
        assert!(host.matches(&TargetInfo::browser("com.google.Chrome", "slack.com")));
        assert!(!host.matches(&TargetInfo::browser("com.google.Chrome", "notslack.com")));
        assert!(!host.matches(&TargetInfo::app("com.google.Chrome")));
        let www = AppMatch::UrlHost("chatgpt.com".into());
        assert!(www.matches(&TargetInfo::browser("firefox", "www.ChatGPT.com")));
    }

    #[test]
    fn precedence() {
        let rules = vec![
            AppRule::new(AppMatch::BundleId("com.google.*".into()), "default"),
            AppRule::new(AppMatch::BundleId("com.google.Chrome".into()), "message"),
            AppRule::new(AppMatch::UrlHost("chatgpt.com".into()), "ai-prompt"),
            AppRule::new(AppMatch::WindowTitle("*Gmail*".into()), "email"),
        ];
        let chrome = TargetInfo::app("com.google.Chrome");
        let c = select_mode(Some(&chrome), &rules, None, "default");
        assert_eq!(c, Choice { mode: "message", reason: Reason::Rule(1) }, "exact beats wildcard");

        let gpt = TargetInfo::browser("com.google.Chrome", "chatgpt.com");
        assert_eq!(select_mode(Some(&gpt), &rules, None, "default").mode, "ai-prompt", "url host first");

        let other =
            TargetInfo { window_title: Some("Inbox - Gmail"), ..TargetInfo::app("org.mozilla.firefox") };
        assert_eq!(select_mode(Some(&other), &rules, None, "default").mode, "email");

        assert_eq!(select_mode(None, &rules, None, "code"), Choice { mode: "code", reason: Reason::Default });
        assert_eq!(select_mode(Some(&gpt), &rules, Some("code"), "default").reason, Reason::Override);
    }

    #[test]
    fn rule_serde_is_flat() {
        let r = AppRule::new(AppMatch::UrlHost("claude.ai".into()), "ai-prompt");
        let s = toml::to_string(&r).unwrap();
        assert!(s.contains("url_host = \"claude.ai\""), "{s}");
        assert_eq!(toml::from_str::<AppRule>(&s).unwrap(), r);
    }
}
