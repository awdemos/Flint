use std::path::PathBuf;

/// Global + project configuration.
pub struct Config {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub working_dir: PathBuf,
}

/// Known backend endpoints for auto-detection.
pub const ROUTAGE_URL: &str = "http://localhost:8080/v1";
pub const CLIPROXYAPI_URL: &str = "http://localhost:8317/v1";

impl Default for Config {
    fn default() -> Self {
        Self {
            // Default to CLIProxyAPI (installed service) first, fall back to routage
            base_url: std::env::var("PI_BASE_URL")
                .unwrap_or_else(|_| CLIPROXYAPI_URL.into()),
            api_key: std::env::var("PI_API_KEY").ok(),
            // Default to Kimi K2.5 (the actual upstream model name).
            // When using routage, override with --model kimi_k2_5 (tensorzero variant).
            model: std::env::var("PI_MODEL")
                .unwrap_or_else(|_| "kimi-k2.6".into()),
            working_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }
}

impl Config {
    pub fn from_args(
        base_url: Option<String>,
        api_key: Option<String>,
        model: Option<String>,
        working_dir: Option<PathBuf>,
    ) -> Self {
        let mut cfg = Self::default();
        if let Some(url) = base_url {
            cfg.base_url = url;
        }
        if let Some(key) = api_key {
            cfg.api_key = Some(key);
        }
        if let Some(m) = model {
            cfg.model = m;
        }
        if let Some(dir) = working_dir {
            cfg.working_dir = dir;
        }
        cfg
    }
}

/// Load AGENTS.md hierarchically: global then project-specific.
pub fn load_agents_md(working_dir: &std::path::Path) -> String {
    let mut parts = Vec::new();

    // Global
    if let Some(home) = dirs::home_dir() {
        let global = home.join("AGENTS.md");
        if global.exists() {
            if let Ok(text) = std::fs::read_to_string(&global) {
                parts.push(format!("# Global AGENTS.md\n{text}"));
            }
        }
    }

    // Project-specific (walk up)
    let mut current = Some(working_dir);
    let mut project_parts = Vec::new();
    while let Some(dir) = current {
        let candidate = dir.join("AGENTS.md");
        if candidate.exists() {
            if let Ok(text) = std::fs::read_to_string(&candidate) {
                project_parts.push((dir.to_path_buf(), text));
            }
        }
        current = dir.parent();
    }
    // Reverse so deepest (most specific) comes last
    project_parts.reverse();
    for (dir, text) in project_parts {
        parts.push(format!(
            "# Project AGENTS.md ({}).md\n{}",
            dir.display(),
            text
        ));
    }

    if parts.is_empty() {
        String::new()
    } else {
        parts.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tempfile::TempDir;

    static CONFIG_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn clean_env() {
        for key in ["PI_BASE_URL", "PI_API_KEY", "PI_MODEL"] {
            std::env::remove_var(key);
        }
    }

    #[test]
    fn test_config_default() {
        let _guard = CONFIG_TEST_LOCK.lock().unwrap();
        clean_env();
        let cfg = Config::default();
        assert_eq!(cfg.base_url, CLIPROXYAPI_URL);
        assert_eq!(cfg.model, "kimi-k2.6");
        assert!(cfg.api_key.is_none());
    }

    #[test]
    fn test_config_from_args() {
        let _guard = CONFIG_TEST_LOCK.lock().unwrap();
        clean_env();
        let cfg = Config::from_args(
            Some("http://custom".into()),
            Some("key123".into()),
            Some("custom-model".into()),
            Some(PathBuf::from("/tmp")),
        );
        assert_eq!(cfg.base_url, "http://custom");
        assert_eq!(cfg.api_key, Some("key123".into()));
        assert_eq!(cfg.model, "custom-model");
        assert_eq!(cfg.working_dir, PathBuf::from("/tmp"));
    }

    #[test]
    fn test_config_env_vars() {
        let _guard = CONFIG_TEST_LOCK.lock().unwrap();
        clean_env();
        std::env::set_var("PI_BASE_URL", "http://env-url");
        std::env::set_var("PI_API_KEY", "env-key");
        std::env::set_var("PI_MODEL", "env-model");
        let cfg = Config::default();
        assert_eq!(cfg.base_url, "http://env-url");
        assert_eq!(cfg.api_key, Some("env-key".into()));
        assert_eq!(cfg.model, "env-model");
        clean_env();
    }

    #[test]
    fn test_config_args_override_env() {
        let _guard = CONFIG_TEST_LOCK.lock().unwrap();
        clean_env();
        std::env::set_var("PI_MODEL", "env-model");
        let cfg = Config::from_args(None, None, Some("arg-model".into()), None);
        assert_eq!(cfg.model, "arg-model");
        clean_env();
    }

    #[test]
    fn test_load_agents_md_empty() {
        let tmp = TempDir::new().unwrap();
        let result = load_agents_md(tmp.path());
        assert!(result.is_empty());
    }

    #[test]
    fn test_load_agents_md_single_file() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("AGENTS.md");
        std::fs::write(&path, "# Rules\nBe nice").unwrap();
        let result = load_agents_md(tmp.path());
        assert!(result.contains("Be nice"));
        assert!(result.contains("Project AGENTS.md"));
    }

    #[test]
    fn test_load_agents_md_hierarchical() {
        let tmp = TempDir::new().unwrap();
        let parent = tmp.path().join("parent");
        let child = parent.join("child");
        std::fs::create_dir_all(&child).unwrap();

        std::fs::write(parent.join("AGENTS.md"), "parent rules").unwrap();
        std::fs::write(child.join("AGENTS.md"), "child rules").unwrap();

        let result = load_agents_md(&child);
        // Child should come after parent (most specific last)
        let parent_pos = result.find("parent rules").unwrap();
        let child_pos = result.find("child rules").unwrap();
        assert!(parent_pos < child_pos);
    }

    #[test]
    fn test_load_agents_md_walks_up() {
        let tmp = TempDir::new().unwrap();
        let sub = tmp.path().join("a/b/c");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(tmp.path().join("AGENTS.md"), "root rules").unwrap();

        let result = load_agents_md(&sub);
        assert!(result.contains("root rules"));
    }

    #[test]
    fn test_known_urls() {
        assert_eq!(CLIPROXYAPI_URL, "http://localhost:8317/v1");
        assert_eq!(ROUTAGE_URL, "http://localhost:8080/v1");
    }
}
