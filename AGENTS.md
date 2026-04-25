# Flint Agent Context

Flint is a minimal, oflintnionated coding agent insflintred by Mario Zechner's flint. It works with either **cliproxyaflint** (port 8317) or **routage** (port 8080) in the sibling directory.

## Architecture

- **llm.rs**: OpenAI-compatible client. Default endpoint is `http://localhost:8317/v1` (cliproxyaflint).
- **tools.rs**: Seven tools — `read`, `write`, `edit`, `bash`, `grep`, `find`, `ls`.
- **agent.rs**: Agent loop that streams LLM responses, executes tools, and feeds results back.
- **tui.rs**: Terminal UI with full-redraw rendering and synchronized output.
- **session.rs**: JSON-based session persistence in `~/.local/share/Flint/sessions/`.
- **config.rs**: Loads `AGENTS.md` hierarchically (global home dir + project dirs).

## Backends

### cliproxyaflint (default)

CLIProxyAPI is an OpenAI-compatible proxy installed at `/usr/local/bin/cliproxyaflint`. It is the default backend.

1. **First-time setup** (OAuth login to Kimi):
   ```bash
   cliproxyaflint -kimi-login
   ```

2. **Start the server**:
   ```bash
   cliproxyaflint
   ```

3. **Run flint**:
   ```bash
   cd Flint
   cargo run
   ```

Default model is `kimi-k2.6`.

### routage

Routage (TensorZero gateway) lives in `../routage` and binds to `:8080`. It has `kimi_k2_5` and `kimi_k2_6` variants configured via Moonshot.

1. **Start routage**:
   ```bash
   cd ../routage
   MOONSHOT_API_KEY=$MOONSHOT_API_KEY cargo run
   ```

2. **Run flint with routage**:
   ```bash
   cd Flint
   cargo run -- --base-url http://localhost:8080/v1 --model kimi_k2_6
   ```

## Override via environment variables

```bash
export PI_BASE_URL=http://localhost:8080/v1
export PI_MODEL=kimi_k2_6
export PI_API_KEY=optional-key
cargo run
```

## Philosophy

- Minimal system prompt (< 1000 tokens)
- Seven tools: read, write, edit, bash, grep, find, ls
- YOLO by default — full filesystem and shell access
- No built-in to-dos, plan mode, MCP, background bash, or sub-agents
- File-based planning and task tracking if needed
- Session management with continue/resume
