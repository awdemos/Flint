use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "flint")]
#[command(about = "A minimal, opinionated coding agent. Works with cliproxyapi or routage.")]
pub struct Args {
    /// Working directory for the session
    #[arg(short, long, value_name = "DIR")]
    pub working_dir: Option<PathBuf>,

    /// LLM base URL (default: http://localhost:8317/v1 for cliproxyapi)
    #[arg(short, long, value_name = "URL")]
    pub base_url: Option<String>,

    /// API key if required by the endpoint
    #[arg(short, long, value_name = "KEY")]
    pub api_key: Option<String>,

    /// Model to use (default: kimi-k2.6; use kimi_k2_6 for routage)
    #[arg(short, long, value_name = "MODEL")]
    pub model: Option<String>,

    /// Continue the latest session
    #[arg(short, long)]
    pub continue_session: bool,

    /// Load a specific session by ID
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,

    /// Run a single prompt and exit (non-interactive)
    #[arg(short, long, value_name = "PROMPT")]
    pub prompt: Option<String>,

    /// Print the current system prompt and exit
    #[arg(long)]
    pub print_system: bool,

    /// List saved sessions
    #[arg(long)]
    pub list_sessions: bool,

    /// Export the session to a markdown file
    #[arg(short, long, value_name = "FILE")]
    pub export: Option<String>,

    /// Print version information
    #[arg(short = 'V', long)]
    pub version: bool,
}
