use std::path::PathBuf;

/// Standard filesystem locations used by the Trophy daemon and UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrophyPaths {
    pub runtime_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl TrophyPaths {
    pub fn socket_path(&self) -> PathBuf {
        self.runtime_dir.join("trophy.sock")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.runtime_dir.join("trophy.lock")
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("trophy.db")
    }

    pub fn sounds_dir(&self) -> PathBuf {
        self.data_dir.join("sounds")
    }
}

/// Resolves Trophy's XDG runtime and data directories.
pub fn default_paths() -> TrophyPaths {
    let runtime_dir = non_empty_env_path("XDG_RUNTIME_DIR").unwrap_or_else(std::env::temp_dir);
    let data_home =
        non_empty_env_path("XDG_DATA_HOME").unwrap_or_else(|| home_dir().join(".local/share"));

    TrophyPaths {
        runtime_dir,
        data_dir: data_home.join("trophy"),
    }
}

/// Expands a leading `~` or `~/` against `$HOME`.
pub fn expand_tilde(path: &str) -> PathBuf {
    if path == "~" {
        return home_dir();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(path)
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn home_dir() -> PathBuf {
    non_empty_env_path("HOME").unwrap_or_else(|| PathBuf::from("~"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_tilde_expands_home() {
        let home = std::env::var("HOME").expect("HOME must be set in test environment");
        let expanded = expand_tilde("~/Videos/Trophy");
        let expanded_str = expanded.to_string_lossy();
        assert!(
            expanded_str.starts_with(&home),
            "expected {expanded_str} to start with {home}"
        );
        assert!(
            expanded_str.ends_with("Videos/Trophy"),
            "expected {expanded_str} to end with Videos/Trophy"
        );
        assert_eq!(expand_tilde("~"), PathBuf::from(&home));
        assert_eq!(expand_tilde("/mnt/clips"), PathBuf::from("/mnt/clips"));
    }

    #[test]
    fn trophy_paths_derive_expected_filenames() {
        let paths = TrophyPaths {
            runtime_dir: PathBuf::from("/run/user/1000"),
            data_dir: PathBuf::from("/home/user/.local/share/trophy"),
        };
        assert_eq!(
            paths.socket_path(),
            PathBuf::from("/run/user/1000/trophy.sock")
        );
        assert_eq!(
            paths.lock_path(),
            PathBuf::from("/run/user/1000/trophy.lock")
        );
        assert_eq!(
            paths.db_path(),
            PathBuf::from("/home/user/.local/share/trophy/trophy.db")
        );
        assert_eq!(
            paths.sounds_dir(),
            PathBuf::from("/home/user/.local/share/trophy/sounds")
        );
    }
}
