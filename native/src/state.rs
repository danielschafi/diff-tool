//! Local UI state: reviewed files per diff, the layout preference, and the
//! navigation mode.
//!
//! Stored as one small JSON document in the platform data directory (or
//! `$DIFF_TOOL_NATIVE_STATE_DIR` when set). Loading is tolerant: a missing
//! or unreadable file yields defaults, never an error in the window.

use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct UiState {
    #[serde(default)]
    pub reviewed: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub read_replies: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_width: Option<u16>,
    #[serde(default)]
    pub hidden_answers: HashMap<String, std::collections::HashSet<String>>,
    #[serde(default)]
    pub split: bool,
    /// `false` scrolls continuously through every file; `true` shows one file.
    #[serde(default)]
    pub single_file: bool,
    /// Preferred file rail width before fitting it to the current window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rail_width: Option<u16>,
    #[serde(default)]
    pub wrap: bool,
}

/// Directory holding `state.json`: env override, then the platform data dir.
pub fn state_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("DIFF_TOOL_NATIVE_STATE_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|d| d.join("Diff Tool"))
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join("Library/Application Support/Diff Tool"))
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let home = std::env::var_os("HOME")?;
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(home).join(".local/share"));
        Some(base.join("diff-tool-native"))
    }
}

pub fn state_path() -> Option<PathBuf> {
    state_dir().map(|d| d.join("state.json"))
}

pub fn load_from(path: &std::path::Path) -> UiState {
    try_load_from(path).unwrap_or_default()
}

/// Load state, treating only a missing file as default state. Malformed or
/// unreadable files report an error so callers can surface a warning.
pub fn try_load_from(path: &std::path::Path) -> std::io::Result<UiState> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(UiState::default()),
        Err(err) => Err(err),
    }
}

pub fn save_to(path: &std::path::Path, state: &UiState) -> std::io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let dir = parent.unwrap_or_else(|| std::path::Path::new("."));
    let file_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid state path")
    })?;
    let mut attempt: u32 = 0;
    loop {
        let tmp = dir.join(format!(
            ".{}.tmp-{}-{}",
            file_name.to_string_lossy(),
            std::process::id(),
            attempt
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(mut file) => {
                let result = (|| -> std::io::Result<()> {
                    use std::io::Write;
                    file.write_all(&json)?;
                    file.sync_all()?;
                    drop(file);
                    std::fs::rename(&tmp, path)
                })();
                if result.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                return result;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 1000 => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "diff-tool-native-state-{name}-{}.json",
            std::process::id()
        ))
    }

    #[test]
    fn round_trips_reviewed_and_split() {
        let path = temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        let mut state = UiState {
            split: true,
            single_file: true,
            rail_width: Some(312),
            ..Default::default()
        };
        state
            .reviewed
            .insert("diff1".into(), vec!["f1".into(), "f2".into()]);
        save_to(&path, &state).unwrap();
        let loaded = load_from(&path);
        assert!(loaded.split);
        assert!(loaded.single_file);
        assert_eq!(loaded.rail_width, Some(312));
        assert_eq!(
            loaded.reviewed["diff1"],
            vec!["f1".to_string(), "f2".to_string()]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_or_corrupt_file_yields_defaults() {
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);
        assert_eq!(load_from(&path).reviewed.len(), 0);
        std::fs::write(&path, b"not json").unwrap();
        let loaded = load_from(&path);
        assert!(!loaded.split && !loaded.single_file && loaded.reviewed.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn older_state_without_navigation_mode_keeps_continuous_default() {
        let path = temp_path("legacy");
        std::fs::write(&path, br#"{"split":true,"reviewed":{"d1":["f1"]}}"#).unwrap();
        let loaded = load_from(&path);
        assert!(loaded.split);
        assert!(!loaded.single_file);
        assert_eq!(loaded.reviewed["d1"], vec!["f1".to_string()]);
        let _ = std::fs::remove_file(&path);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "diff-tool-native-state-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn try_load_reports_corrupt_and_accepts_missing() {
        let dir = temp_dir("try-load");
        let missing = dir.join("missing.json");
        assert_eq!(try_load_from(&missing).unwrap().reviewed.len(), 0);

        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, b"not json").unwrap();
        let err = try_load_from(&corrupt).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_replaces_existing_file_without_temp_leftovers() {
        let dir = temp_dir("replace");
        let path = dir.join("state.json");
        std::fs::write(&path, br#"{"split":true,"reviewed":{"old":["x"]}}"#).unwrap();
        let state = UiState {
            split: false,
            single_file: true,
            ..Default::default()
        };
        save_to(&path, &state).unwrap();
        let loaded = try_load_from(&path).unwrap();
        assert!(!loaded.split);
        assert!(loaded.single_file);
        assert!(loaded.reviewed.is_empty());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() != "state.json")
            .collect();
        assert!(leftovers.is_empty(), "leftover files: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_failure_removes_temp_file() {
        let dir = temp_dir("failure-dir-target");
        let target = dir.join("as-dir");
        std::fs::create_dir(&target).unwrap();
        let state = UiState {
            single_file: true,
            ..Default::default()
        };
        let err = save_to(&target, &state).unwrap_err();
        assert_ne!(err.kind(), std::io::ErrorKind::NotFound);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .filter(|n| n.to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn save_failure_keeps_original_settings_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("failure-readonly");
        let path = dir.join("state.json");
        let original = br#"{"split":true,"reviewed":{"keep":["f"]}}"#;
        std::fs::write(&path, original).unwrap();
        let mut perms = std::fs::metadata(&dir).unwrap().permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(&dir, perms).unwrap();
        let state = UiState {
            single_file: true,
            ..Default::default()
        };
        let result = save_to(&path, &state);
        let mut perms = std::fs::metadata(&dir).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&dir, perms).unwrap();
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_ends_with_state_json() {
        if let Some(path) = state_path() {
            assert_eq!(path.file_name().unwrap(), "state.json");
        }
    }
}
