use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::CheckError;
use crate::schema::is_valid_id;

/// Operator-owned host inventory configuration loaded from TOML.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub hosts: Vec<HostConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    pub id: String,
    /// SSH alias for remote hosts; empty only when `local = true`.
    #[serde(default)]
    pub ssh_alias: String,
    /// This machine itself (e.g. the Seattle gateway host). Fleet
    /// collection includes it instead of requiring a separate local call.
    #[serde(default)]
    pub local: bool,
}

fn is_valid_ssh_alias(alias: &str) -> bool {
    if alias.is_empty() || alias.len() > 128 || alias.starts_with('-') {
        return false;
    }
    alias
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl Config {
    pub fn from_toml_str(content: &str) -> Result<Self, CheckError> {
        let cfg: Config = toml::from_str(content)
            .map_err(|e| CheckError::Config(format!("invalid TOML: {e}")))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), CheckError> {
        let mut seen = HashSet::with_capacity(self.hosts.len());
        let mut has_local = false;
        for host in &self.hosts {
            if !is_valid_id(&host.id) {
                return Err(CheckError::Config(format!(
                    "invalid host id '{}' (must match ^[a-z][a-z0-9_-]{{0,31}}$)",
                    host.id
                )));
            }
            if host.id == "local" {
                return Err(CheckError::Config(
                    "host id 'local' is reserved for this machine".to_string(),
                ));
            }
            if !seen.insert(&host.id) {
                return Err(CheckError::Config(format!(
                    "duplicate host id '{}'",
                    host.id
                )));
            }
            if host.local {
                if has_local {
                    return Err(CheckError::Config(
                        "inventory accepts at most one local host".to_string(),
                    ));
                }
                has_local = true;
                if !host.ssh_alias.is_empty() && !is_valid_ssh_alias(&host.ssh_alias) {
                    return Err(CheckError::Config(format!(
                        "invalid ssh_alias '{}' for host '{}'",
                        host.ssh_alias, host.id
                    )));
                }
                continue;
            }
            if !is_valid_ssh_alias(&host.ssh_alias) {
                return Err(CheckError::Config(format!(
                    "invalid ssh_alias '{}' for host '{}'",
                    host.ssh_alias, host.id
                )));
            }
        }
        Ok(())
    }

    pub fn host_ids(&self) -> Vec<String> {
        self.hosts.iter().map(|h| h.id.clone()).collect()
    }

    pub fn find_host(&self, id: &str) -> Option<&HostConfig> {
        self.hosts.iter().find(|h| h.id == id)
    }
}

/// Returns the default platform configuration file path (`hosts.toml`).
pub fn default_config_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("JOONS_CHECK_CONFIG") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }

    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(|base| PathBuf::from(base).join("joons-check").join("hosts.toml"))
    }

    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("joons-check").join("hosts.toml"));
        }
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("joons-check")
                .join("hosts.toml")
        })
    }
}

/// Loads configuration from an explicit path (must exist) or the default path (optional if absent).
pub fn load_config(explicit_path: Option<&Path>) -> Result<Config, CheckError> {
    if let Some(path) = explicit_path {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            CheckError::Config(format!("failed to read config '{}': {e}", path.display()))
        })?;
        return Config::from_toml_str(&raw);
    }

    if let Some(path) = default_config_path()
        && path.exists()
    {
        let raw = std::fs::read_to_string(&path).map_err(|e| {
            CheckError::Config(format!("failed to read config '{}': {e}", path.display()))
        })?;
        return Config::from_toml_str(&raw);
    }

    Ok(Config::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_one_inventory_entry_can_represent_this_machine() {
        let remote = "[[hosts]]\nid='remote'\nssh_alias='remote'\n";
        let first = "[[hosts]]\nid='first'\nlocal=true\n";
        let second = "[[hosts]]\nid='second'\nlocal=true\n";
        assert!(Config::from_toml_str(remote).is_ok());
        assert!(Config::from_toml_str(&format!("{first}{remote}")).is_ok());
        let err = Config::from_toml_str(&format!("{first}{remote}{second}")).unwrap_err();
        assert!(err.to_string().contains("at most one local"));
    }

    #[test]
    fn local_host_needs_no_ssh_alias() {
        let cfg = Config::from_toml_str(
            "[[hosts]]\nid = \"seattle\"\nlocal = true\n\n[[hosts]]\nid = \"shanghai\"\nssh_alias = \"joons-shanghai\"\n",
        )
        .unwrap();
        assert_eq!(cfg.host_ids(), vec!["seattle", "shanghai"]);
        assert!(cfg.hosts[0].local);
    }

    #[test]
    fn remote_host_still_needs_valid_alias() {
        assert!(Config::from_toml_str("[[hosts]]\nid = \"x\"\n").is_err());
    }
}
