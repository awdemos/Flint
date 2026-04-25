use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::llm::Message;

/// A persisted session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub created_at: String,
    pub working_dir: String,
    pub messages: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub total_prompt_tokens: u64,
    #[serde(default)]
    pub total_completion_tokens: u64,
}

impl Session {
    pub fn new(working_dir: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            working_dir: working_dir.into(),
            messages: Vec::new(),
            title: None,
            total_prompt_tokens: 0,
            total_completion_tokens: 0,
        }
    }

    pub fn session_dir() -> Result<PathBuf> {
        if let Ok(dir) = std::env::var("FLINT_TEST_SESSION_DIR") {
            let path = PathBuf::from(dir);
            std::fs::create_dir_all(&path)?;
            return Ok(path);
        }
        let home = dirs::home_dir().context("no home dir")?;
        let dir = home.join(".local/share/flint/sessions");
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    pub fn path(&self) -> Result<PathBuf> {
        Ok(Self::session_dir()?.join(format!("{}.json", self.id)))
    }

    pub fn save(&self) -> Result<()> {
        let path = self.path()?;
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, json)?;
        Ok(())
    }

    pub fn load(id: &str) -> Result<Self> {
        let path = Self::session_dir()?.join(format!("{id}.json"));
        let json = std::fs::read_to_string(&path)?;
        let session: Session = serde_json::from_str(&json)?;
        Ok(session)
    }

    pub fn list() -> Result<Vec<Session>> {
        let dir = Self::session_dir()?;
        let mut sessions = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Ok(json) = std::fs::read_to_string(&path) {
                    if let Ok(session) = serde_json::from_str::<Session>(&json) {
                        sessions.push(session);
                    }
                }
            }
        }
        sessions.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(sessions)
    }

    pub fn latest() -> Result<Option<Session>> {
        let sessions = Self::list()?;
        Ok(sessions.into_iter().next())
    }

    pub fn export_to_markdown(&self, path: &std::path::Path) -> Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(path)?;
        writeln!(file, "# Session {}\n", self.id)?;
        writeln!(file, "**Created:** {}\n", self.created_at)?;
        writeln!(file, "**Working directory:** {}\n", self.working_dir)?;
        if let Some(title) = &self.title {
            writeln!(file, "**Title:** {title}\n")?;
        }
        writeln!(file, "---\n")?;

        for msg in &self.messages {
            match msg.role.as_str() {
                "system" => {
                    writeln!(file, "## System\n")?;
                    if let Some(content) = &msg.content {
                        writeln!(file, "{content}\n")?;
                    }
                }
                "user" => {
                    writeln!(file, "## User\n")?;
                    if let Some(content) = &msg.content {
                        writeln!(file, "{content}\n")?;
                    }
                }
                "assistant" => {
                    writeln!(file, "## Assistant\n")?;
                    if let Some(content) = &msg.content {
                        writeln!(file, "{content}\n")?;
                    }
                    if let Some(tool_calls) = &msg.tool_calls {
                        for tc in tool_calls {
                            if let Some(func) = &tc.function {
                                let name = func.name.as_deref().unwrap_or("?");
                                writeln!(file, "**Tool call:** `{}({})`\n", name, func.arguments)?;
                            }
                        }
                    }
                }
                "tool" => {
                    writeln!(file, "## Tool Result\n")?;
                    if let Some(content) = &msg.content {
                        writeln!(file, "```\n{content}\n```\n")?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
static SESSION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub fn with_temp_session_dir<F>(f: F)
where
    F: FnOnce(),
{
    let _guard = SESSION_TEST_LOCK.lock().unwrap();
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().to_string_lossy().to_string();
    std::env::set_var("FLINT_TEST_SESSION_DIR", &path);
    f();
    std::env::remove_var("FLINT_TEST_SESSION_DIR");
    let _ = tmp.close();
}

#[cfg(test)]
#[allow(clippy::await_holding_lock)]
pub async fn with_temp_session_dir_async<F, Fut>(f: F)
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let _guard = SESSION_TEST_LOCK.lock().unwrap();
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().to_string_lossy().to_string();
    std::env::set_var("FLINT_TEST_SESSION_DIR", &path);
    f().await;
    std::env::remove_var("FLINT_TEST_SESSION_DIR");
    let _ = tmp.close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_session_new() {
        let s = Session::new("/tmp/test");
        assert_eq!(s.working_dir, "/tmp/test");
        assert!(s.messages.is_empty());
        assert!(s.title.is_none());
        assert_eq!(s.total_prompt_tokens, 0);
        assert_eq!(s.total_completion_tokens, 0);
    }

    #[test]
    fn test_session_save_and_load() {
        with_temp_session_dir(|| {
            let mut s = Session::new("/tmp/wd");
            s.title = Some("test session".into());
            s.messages.push(Message::user("hello"));
            s.save().unwrap();

            let loaded = Session::load(&s.id).unwrap();
            assert_eq!(loaded.id, s.id);
            assert_eq!(loaded.title, Some("test session".into()));
            assert_eq!(loaded.working_dir, "/tmp/wd");
            assert_eq!(loaded.messages.len(), 1);
            assert_eq!(loaded.messages[0].role, "user");
        });
    }

    #[test]
    fn test_session_list() {
        with_temp_session_dir(|| {
            let s1 = Session::new("/tmp/a");
            s1.save().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(10));
            let s2 = Session::new("/tmp/b");
            s2.save().unwrap();

            let list = Session::list().unwrap();
            assert_eq!(list.len(), 2);
            // Should be sorted newest first
            assert_eq!(list[0].id, s2.id);
            assert_eq!(list[1].id, s1.id);
        });
    }

    #[test]
    fn test_session_latest() {
        with_temp_session_dir(|| {
            assert!(Session::latest().unwrap().is_none());

            let s = Session::new("/tmp/wd");
            s.save().unwrap();

            let latest = Session::latest().unwrap().unwrap();
            assert_eq!(latest.id, s.id);
        });
    }

    #[test]
    fn test_session_export_to_markdown() {
        with_temp_session_dir(|| {
            let mut s = Session::new("/tmp/wd");
            s.title = Some("my session".into());
            s.messages.push(Message::system("be helpful"));
            s.messages.push(Message::user("hello"));
            s.messages.push(Message::assistant("hi there"));
            s.save().unwrap();

            let tmp = TempDir::new().unwrap();
            let md_path = tmp.path().join("out.md");
            s.export_to_markdown(&md_path).unwrap();

            let md = std::fs::read_to_string(&md_path).unwrap();
            assert!(md.contains("# Session"));
            assert!(md.contains("**Title:** my session"));
            assert!(md.contains("## System"));
            assert!(md.contains("## User"));
            assert!(md.contains("## Assistant"));
            assert!(md.contains("hi there"));
        });
    }

    #[test]
    fn test_session_export_with_tool_calls() {
        with_temp_session_dir(|| {
            let mut s = Session::new("/tmp/wd");
            let mut msg = Message::assistant("calling tool");
            msg.tool_calls = Some(vec![crate::llm::ToolCall {
                id: Some("call_1".into()),
                call_type: Some("function".into()),
                function: Some(crate::llm::FunctionCall {
                    name: Some("read".into()),
                    arguments: "{}".into(),
                }),
                index: None,
            }]);
            s.messages.push(msg);
            s.save().unwrap();

            let tmp = TempDir::new().unwrap();
            let md_path = tmp.path().join("out.md");
            s.export_to_markdown(&md_path).unwrap();

            let md = std::fs::read_to_string(&md_path).unwrap();
            assert!(md.contains("**Tool call:**"));
        });
    }
}
