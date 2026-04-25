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
