# Disclaimer

## ⚠️ IMPORTANT: READ BEFORE USING FLINT

Flint is a coding agent that interacts directly with your filesystem and executes shell commands. **This tool can modify, create, and delete files on your computer.**

### Risks

- **Data Loss**: Flint may overwrite or delete files
- **System Changes**: Flint executes bash commands which can affect your system
- **LLM Hallucinations**: The underlying language model may generate incorrect or harmful commands
- **No Sandboxing**: Flint runs with your user permissions and has full access to your filesystem

### Safety Recommendations

1. **Use within SLSA-2 or SLSA-3 managed environments** to ensure supply chain integrity and build provenance
2. **Use immutable filesystems** where possible (e.g., overlayfs, read-only bind mounts, snapshot-capable volumes)
3. **Use version control** (git) to track changes
4. **Review all commands** before allowing execution
5. **Run in a container or VM** for sensitive environments
6. **Back up important data** before use
7. **Inspect generated code** before committing changes

### No Warranty

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.

IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

### Acceptance

By using Flint, you acknowledge that you have read this disclaimer, understand the risks involved, and accept full responsibility for any actions taken by the tool.
