#[derive(Debug, Clone)]
pub enum SlashAction {
    Quit,
    Clear,
    Model(String),
    Session,
    Copy,
    Help,
    Unknown(String),
}

pub fn parse(input: &str) -> Option<SlashAction> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let parts: Vec<&str> = trimmed.splitn(2, ' ').collect();
    let cmd = parts[0];
    let rest = parts.get(1).map(|s| s.trim()).unwrap_or("");

    match cmd {
        "/quit" | "/q" => Some(SlashAction::Quit),
        "/clear" => Some(SlashAction::Clear),
        "/model" => {
            if rest.is_empty() {
                Some(SlashAction::Unknown("Usage: /model <model-name>".into()))
            } else {
                Some(SlashAction::Model(rest.into()))
            }
        }
        "/session" => Some(SlashAction::Session),
        "/copy" => Some(SlashAction::Copy),
        "/help" => Some(SlashAction::Help),
        _ => Some(SlashAction::Unknown(format!("Unknown command: {cmd}"))),
    }
}

pub fn help_text() -> String {
    r#"Available slash commands:
  /quit, /q    Exit the agent
  /clear       Clear the conversation history
  /model <n>   Switch to a different model
  /session     Show session info
  /copy        Copy last assistant message to clipboard
  /help        Show this help message
"#
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_not_slash() {
        assert!(parse("hello world").is_none());
    }

    #[test]
    fn test_parse_quit() {
        assert!(matches!(parse("/quit"), Some(SlashAction::Quit)));
        assert!(matches!(parse("/q"), Some(SlashAction::Quit)));
    }

    #[test]
    fn test_parse_clear() {
        assert!(matches!(parse("/clear"), Some(SlashAction::Clear)));
    }

    #[test]
    fn test_parse_model() {
        assert!(matches!(parse("/model gpt-4"), Some(SlashAction::Model(m)) if m == "gpt-4"));
        assert!(matches!(parse("/model"), Some(SlashAction::Unknown(_))));
    }

    #[test]
    fn test_parse_help() {
        assert!(matches!(parse("/help"), Some(SlashAction::Help)));
    }

    #[test]
    fn test_parse_unknown() {
        assert!(matches!(parse("/foo"), Some(SlashAction::Unknown(_))));
    }
}
