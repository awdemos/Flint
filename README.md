# 🔥 Flint

> *Strike the spark. Code ignites.*

A minimal, opinionated coding agent for the impatient. Written in Rust. Inspired by [Mario Zechner's pi](https://mariozechner.at/blog/2025-11-30-pi.html), rebuilt for those who prefer their tools hard, small, and composable.

## Philosophy

**Reproducible. Observable. Composable.**

- **Seven tools, no more**: `read`, `write`, `edit`, `bash`, `grep`, `find`, `ls`. No MCP, no plan mode, no sub-agents, no bloat.
- **YOLO by default**: Full filesystem and shell access. You asked for an agent, not a babysitter.
- **Context you control**: Hierarchical `AGENTS.md` loading. System prompt stays under 1000 tokens.
- **Streaming TUI**: Real-time differential rendering. No flicker, no waiting.
- **Sessions that persist**: JSON-based, auto-titled, token-tracked. Resume anywhere, export to Markdown.

## Quick Start

```bash
# 1. Start your backend (routage or cliproxyapi)
cd ../routage && cargo run

# 2. Strike flint
cd ../flint && cargo run
```

## Usage

```bash
flint                           # Interactive TUI
flint -p "refactor auth.rs"     # One-shot headless
flint -c                        # Continue last session
flint --session <ID>            # Resume specific session
flint --list-sessions           # Show all sessions
flint --export out.md           # Export to Markdown
flint --print-system            # Inspect system prompt
```

## Environment

| Variable | Default | Description |
|----------|---------|-------------|
| `PI_BASE_URL` | `http://localhost:8317/v1` | LLM endpoint |
| `PI_API_KEY` | none | API key if required |
| `PI_MODEL` | `kimi-k2.6` | Model name |

Auto-fallback: If `8317` is down and `8080` (routage) is up, Flint switches automatically.

## Slash Commands

| Command | Action |
|---------|--------|
| `/q`, `/quit` | Exit |
| `/clear` | Wipe history |
| `/model <name>` | Hot-swap models |
| `/session` | Show session info |
| `/copy` | Copy last assistant message |
| `/help` | This list |

## AGENTS.md

Create `AGENTS.md` in your project root (or `~/AGENTS.md` for global). Deepest directory wins. This is how you teach Flint about your codebase conventions, architecture, and preferences.

```markdown
# My Project

Use anyhow for errors. Prefer `match` over `if let` for exhaustive checks.
Never use `unwrap()` in production code.
```

## Architecture

| Module | Purpose |
|--------|---------|
| `llm.rs` | OpenAI-compatible streaming client |
| `tools.rs` | Tool definitions and execution |
| `agent.rs` | LLM loop with multi-tool-call handling |
| `tui.rs` | Retained-mode terminal UI |
| `session.rs` | Persistence, titles, tokens |
| `config.rs` | Hierarchical `AGENTS.md` loader |
| `slash.rs` | Command parser |

## Disclaimer

**USE AT YOUR OWN RISK.** This tool executes bash commands and modifies files on your system automatically based on LLM-generated responses. The author(s) make no claims of responsibility for any damage, data loss, or unintended consequences that may result from using this software. By using Flint, you acknowledge that you understand these risks and accept full responsibility for any actions taken by the tool.

## License

MIT License

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
