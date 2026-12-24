//! `[status_bar]` config section.

use std::time::Duration;

use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;

use crate::display::color::Rgb;

/// Edge of the window the bar is at.
#[derive(ConfigDeserialize, Serialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarPosition {
    #[default]
    Bottom,
    Top,
}

/// Part of the bar.
#[derive(ConfigDeserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentName {
    Host,
    Directory,
    Git,
    /// Nix shell, Kubernetes context, cloud profiles and the like.
    Environment,
    /// The running command, or how the last one ended.
    State,
    Recording,
    Clock,
}

/// How to show hosts whose name matches.
#[derive(ConfigDeserialize, Serialize, Default, Clone, Debug, PartialEq, Eq)]
pub struct HostRule {
    /// Host name with `*` and `?`, or `user@host`.
    pub pattern: String,
    /// Shown in front of the name.
    pub label: Option<String>,
    /// Red without one.
    pub color: Option<Rgb>,
}

/// `[status_bar]` config section.
#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct StatusBarConfig {
    /// Show the bar.
    pub enabled: bool,

    /// Edge of the window it is at.
    pub position: BarPosition,

    /// Show the time.
    pub clock: bool,

    /// Show the state of the git repository.
    pub git: bool,

    /// Seconds after which finished commands cause a notification if the window is not focused, 0
    /// for none.
    pub notify_after: u64,

    /// The first match counts.
    pub host_rules: Vec<HostRule>,

    /// Names of Kubernetes contexts to warn about, with `*` and `?`. This is also for
    /// [context rows](crate::claritty::overlay::context).
    pub warn_contexts: Vec<String>,

    /// Parts that may show.
    pub segments: Vec<SegmentName>,
}

impl Default for StatusBarConfig {
    fn default() -> Self {
        use SegmentName::{Clock, Directory, Environment, Git, Host, Recording, State};
        Self {
            enabled: true,
            position: Default::default(),
            clock: false,
            git: true,
            notify_after: 30,
            host_rules: Vec::new(),
            warn_contexts: ["*prod*", "*production*", "*prd*", "*live*"].map(Into::into).into(),
            segments: vec![Host, Directory, Git, Environment, State, Recording, Clock],
        }
    }
}

impl StatusBarConfig {
    /// Where a new window needs a row for the bar.
    pub fn reserved(&self) -> Option<BarPosition> {
        self.enabled.then_some(self.position)
    }

    pub fn notify_after(&self) -> Option<Duration> {
        (self.notify_after != 0).then(|| Duration::from_secs(self.notify_after))
    }

    /// Whether a part may show.
    pub fn shows(&self, segment: SegmentName) -> bool {
        self.segments.contains(&segment)
            && match segment {
                SegmentName::Git => self.git,
                SegmentName::Clock => self.clock,
                _ => true,
            }
    }

    /// The rule for a host known by these names.
    pub fn host_rule<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> Option<&HostRule> {
        let names: Vec<_> = names.into_iter().collect();
        self.host_rules.iter().find(|rule| names.iter().any(|name| glob(&rule.pattern, name)))
    }
}

/// Whether text matches a pattern in which `*` stands for anything and `?` for one character. Case
/// does not matter.
pub fn glob(pattern: &str, text: &str) -> bool {
    let lower = |text: &str| text.to_lowercase().chars().collect::<Vec<_>>();
    let (pattern, text) = (lower(pattern), lower(text));

    let (mut p, mut t) = (0, 0);
    // Where to go on if the last `*` has to take one more character.
    let mut retry = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                p += 1;
                retry = Some((p, t));
            },
            Some(c) if *c == '?' || *c == text[t] => {
                p += 1;
                t += 1;
            },
            _ => {
                let Some((star, start)) = retry else { return false };
                (p, t) = (star, start + 1);
                retry = Some((star, start + 1));
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        for (pattern, text) in [
            ("*prod*", "api-PROD-1"),
            ("*", ""),
            ("api-?", "api-1"),
            ("deploy@*", "deploy@web"),
            ("a*b*c", "aXbXbYc"),
            ("**x", "x"),
        ] {
            assert!(glob(pattern, text), "{pattern} {text}");
        }
        for (pattern, text) in [("prod", "prod-1"), ("api-?", "api-"), ("a*b", "abc"), ("", "x")] {
            assert!(!glob(pattern, text), "{pattern} {text}");
        }
    }

    #[test]
    fn parsing() {
        assert_eq!(toml::from_str::<StatusBarConfig>("").unwrap(), StatusBarConfig::default());
        let config: StatusBarConfig = toml::from_str(
            r##"
            position = "Top"
            clock = true
            git = false
            notify_after = 0
            warn_contexts = ["eu-*"]
            segments = ["host", "Git", "clock"]
            host_rules = [
                { pattern = "*prod*", label = "PROD", color = "#ff0000" },
                { pattern = "*" },
            ]
            "##,
        )
        .unwrap();
        assert_eq!(config.reserved(), Some(BarPosition::Top));
        assert_eq!(config.notify_after(), None);
        assert_eq!(config.warn_contexts, ["eu-*"]);
        assert!(config.shows(SegmentName::Host) && config.shows(SegmentName::Clock));
        assert!(!config.shows(SegmentName::Git) && !config.shows(SegmentName::State));

        let label = |names: &[&str]| {
            config.host_rule(names.iter().copied()).and_then(|rule| rule.label.as_deref())
        };
        assert_eq!(label(&["web", "me@prod-1"]), Some("PROD"));
        assert_eq!(label(&["web"]), None);
        assert_eq!(StatusBarConfig::default().host_rule(["prod"]), None);
    }
}
