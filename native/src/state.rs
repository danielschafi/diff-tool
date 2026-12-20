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
    pub split: bool,
    /// `false` scrolls continuously through every file; `true` shows one file.
    #[serde(default)]
    pub single_file: bool,
}

/// Directory holding `state.json`: env override, then the platform data dir.
pub fn state_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("DIFF_TOOL_NATIVE_STATE_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")?;
    let home = PathBuf::from(home);
    if cfg!(target_os = "macos") {
        Some(home.join("Library/Application Support/Diff Tool"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| Some(home.join("AppData/Roaming")))
            .map(|d| d.join("Diff Tool"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(home.join(".local/share")))
            .map(|d| d.join("diff-tool-native"))
    }
}

pub fn state_path() -> Option<PathBuf> {
    state_dir().map(|d| d.join("state.json"))
}

pub fn load_from(path: &std::path::Path) -> UiState {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_to(path: &std::path::Path, state: &UiState) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, json)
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
            ..Default::default()
        };
        state
            .reviewed
            .insert("diff1".into(), vec!["f1".into(), "f2".into()]);
        save_to(&path, &state).unwrap();
        let loaded = load_from(&path);
        assert!(loaded.split);
        assert!(loaded.single_file);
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

    #[test]
    fn path_ends_with_state_json() {
        if let Some(path) = state_path() {
            assert_eq!(path.file_name().unwrap(), "state.json");
        }
    }
}
