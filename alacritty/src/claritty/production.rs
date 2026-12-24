//! `[production]` config section: where commands that destroy something have to be confirmed.
//!
//! What is production and which commands are risky is decided in [`claritty_core::production`].

use std::sync::Arc;

use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;
use claritty_core::production::Rules;

use crate::claritty::overlay::StatusBarConfig;

#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ProductionConfig {
    /// Turns all of it off.
    pub enabled: bool,

    /// Patterns of hosts that are production.
    pub hosts: Vec<String>,

    /// Patterns of Kubernetes contexts that are production.
    pub kube_contexts: Vec<String>,

    /// Patterns of more command lines that need confirmation.
    pub confirm: Vec<String>,

    /// Patterns of commands that need none.
    pub allow: Vec<String>,

    /// Names of built-in rules that are off.
    pub disable: Vec<String>,

    /// Confirm everything that is not known to only read.
    pub confirm_all: bool,

    /// Hold back Enter in shells that cannot do it themselves.
    pub hold_without_integration: bool,
}

impl Default for ProductionConfig {
    fn default() -> Self {
        let Rules {
            enabled,
            hosts,
            kube_contexts,
            confirm,
            allow,
            disable,
            confirm_all,
            hold_without_integration,
        } = Rules::default();
        Self {
            enabled,
            hosts,
            kube_contexts,
            confirm,
            allow,
            disable,
            confirm_all,
            hold_without_integration,
        }
    }
}

impl ProductionConfig {
    /// The rules for the terminal.
    ///
    /// `status_bar.warn_contexts` is the older way to name Kubernetes contexts. Its default is a
    /// guess that is good enough for a color, but not for asking, so only a list the user wrote
    /// counts.
    pub fn rules(&self, status_bar: &StatusBarConfig) -> Arc<Rules> {
        let mut kube_contexts = self.kube_contexts.clone();
        if status_bar.warn_contexts != StatusBarConfig::default().warn_contexts {
            kube_contexts.extend(status_bar.warn_contexts.iter().cloned());
        }
        Arc::new(Rules {
            enabled: self.enabled,
            hosts: self.hosts.clone(),
            kube_contexts,
            confirm: self.confirm.clone(),
            allow: self.allow.clone(),
            disable: self.disable.clone(),
            confirm_all: self.confirm_all,
            hold_without_integration: self.hold_without_integration,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration() {
        let bar = StatusBarConfig::default();
        assert_eq!(*ProductionConfig::default().rules(&bar), Rules::default());
        assert!(!ProductionConfig::default().rules(&bar).is_active());

        let config: ProductionConfig = toml::from_str(
            r#"
            hosts = ["prod-*"]
            kube_contexts = ["live-*"]
            confirm = ["deploy *"]
            allow = ["rm -rf /tmp/*"]
            disable = ["git"]
            confirm_all = true
            hold_without_integration = false
            "#,
        )
        .unwrap();
        let rules = config.rules(&bar);
        assert!(rules.is_active() && rules.confirm_all && !rules.hold_without_integration);
        assert_eq!(rules.kube_contexts, ["live-*"]);

        let bar = StatusBarConfig { warn_contexts: vec!["eu-*".into()], ..bar };
        assert_eq!(config.rules(&bar).kube_contexts, ["live-*", "eu-*"]);
    }
}
