use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub width: Option<usize>,
    pub wrap: Option<bool>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Credentials {
    #[serde(flatten)]
    games: BTreeMap<String, BTreeMap<String, String>>,
}

impl Credentials {
    pub fn password(&self, game: &str, level: u32) -> Option<&str> {
        self.games
            .get(game)
            .and_then(|levels| levels.get(&level.to_string()))
            .map(String::as_str)
    }

    pub fn set(&mut self, game: &str, level: u32, password: &str) {
        self.games
            .entry(game.to_string())
            .or_default()
            .insert(level.to_string(), password.to_string());
    }

    pub fn remove(&mut self, game: &str, level: u32) -> bool {
        let mut empty = false;
        let removed = match self.games.get_mut(game) {
            Some(levels) => {
                let removed = levels.remove(&level.to_string()).is_some();
                empty = levels.is_empty();
                removed
            }
            None => false,
        };
        if empty {
            self.games.remove(game);
        }
        removed
    }

    pub fn levels(&self, game: &str) -> Vec<u32> {
        let mut levels: Vec<u32> = self
            .games
            .get(game)
            .map(|levels| {
                levels
                    .keys()
                    .filter_map(|level| level.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        levels.sort_unstable();
        levels
    }
}

pub fn load() -> Result<Config> {
    let Some(path) = config_path() else {
        return Ok(Config::default());
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Config::default());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    toml::from_str(&text).with_context(|| format!("could not parse {}", path.display()))
}

pub fn load_credentials() -> Result<Credentials> {
    let Some(path) = credentials_path() else {
        return Ok(Credentials::default());
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Credentials::default());
        }
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    toml::from_str(&text).with_context(|| format!("could not parse {}", path.display()))
}

pub fn save_credentials(credentials: &Credentials) -> Result<()> {
    let path = credentials_path().ok_or_else(|| {
        anyhow::anyhow!("cannot locate a config directory; set HOME or XDG_CONFIG_HOME")
    })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("credentials path has no parent directory"))?;
    fs::create_dir_all(parent).with_context(|| format!("could not create {}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let text =
        toml::to_string_pretty(credentials).context("could not serialize the credentials file")?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(
        ".credentials.toml.{}.{nanos}.tmp",
        std::process::id()
    ));

    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write = (|| -> Result<()> {
        let mut file = options
            .open(&temp)
            .with_context(|| format!("could not create {}", temp.display()))?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("could not write {}", temp.display()))?;
        file.flush()?;
        Ok(())
    })();
    if let Err(error) = write {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    #[cfg(windows)]
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    if let Err(error) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("could not replace {}", path.display()));
    }
    Ok(())
}

pub fn config_path() -> Option<PathBuf> {
    config_home().map(|home| config_path_in(&home))
}

pub fn credentials_path() -> Option<PathBuf> {
    config_home().map(|home| credentials_path_in(&home))
}

fn config_path_in(home: &Path) -> PathBuf {
    home.join("otw").join("config.toml")
}

fn credentials_path_in(home: &Path) -> PathBuf {
    home.join("otw").join("credentials.toml")
}

fn config_home() -> Option<PathBuf> {
    if let Some(path) = env::var_os("XDG_CONFIG_HOME")
        && !path.is_empty()
    {
        return Some(PathBuf::from(path));
    }
    #[cfg(windows)]
    if let Some(path) = env::var_os("APPDATA")
        && !path.is_empty()
    {
        return Some(PathBuf::from(path));
    }
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .map(|home| home.join(".config"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_width_and_rejects_unknown_settings() {
        let config: Config = toml::from_str("width = 100").unwrap();
        assert_eq!(config.width, Some(100));
        let config: Config = toml::from_str("wrap = false").unwrap();
        assert_eq!(config.wrap, Some(false));
        assert!(toml::from_str::<Config>("widht = 100").is_err());
    }

    #[test]
    fn locates_the_standard_config_path() {
        let home = Path::new("/home/me");
        assert_eq!(config_path_in(home), Path::new("/home/me/otw/config.toml"));
        assert_eq!(
            credentials_path_in(home),
            Path::new("/home/me/otw/credentials.toml")
        );
    }

    #[test]
    fn reads_passwords_by_game_and_level() {
        let credentials: Credentials =
            toml::from_str("[bandit]\n0 = \"one\"\n1 = \"two\"\n").unwrap();
        assert_eq!(credentials.password("bandit", 0), Some("one"));
        assert_eq!(credentials.password("bandit", 1), Some("two"));
        assert_eq!(credentials.password("bandit", 2), None);
        assert_eq!(credentials.password("natas", 0), None);
    }

    #[test]
    fn saves_and_removes_passwords() {
        let mut credentials = Credentials::default();
        credentials.set("bandit", 3, "secret");
        assert_eq!(credentials.password("bandit", 3), Some("secret"));
        assert_eq!(credentials.levels("bandit"), vec![3]);

        let text = toml::to_string_pretty(&credentials).unwrap();
        assert!(text.contains("[bandit]"), "{text}");
        assert!(text.contains("3 = \"secret\""), "{text}");

        assert!(credentials.remove("bandit", 3));
        assert!(!credentials.remove("bandit", 3));
        assert!(credentials.levels("bandit").is_empty());
        assert!(
            !toml::to_string_pretty(&credentials)
                .unwrap()
                .contains("bandit")
        );
    }
}
