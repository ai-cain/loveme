# loveme
♡ Your favorite dependency. A lightweight, open-source AI companion with voice, memory, personality, and system awareness. Built with Rust and love.

## Status

Early development. The daemon and terminal client support local mock chat, tasks, reminders, and explicit memories. The OpenRouter and OVHcloud integrations are experimental and have not been verified with live requests.

## Development

Install stable Rust, then run `cargo test --workspace`. See [CONTRIBUTING.md](CONTRIBUTING.md) for checks.

## Run the desktop app

On Linux with Rust, pnpm, and the Tauri GTK/WebKit development libraries installed, start both the daemon and desktop UI with one command:

```bash
./scripts/dev-desktop.sh
```

On start the daemon checks which connections work and uses your signed-in `claude` CLI if there is one; otherwise the app asks you to connect a provider before you can chat. Use **Change provider** in Settings to switch at any time (Claude CLI, OVHcloud, OpenRouter when `OPENROUTER_API_KEY` was set at start, or Mock). Codex CLI is detected but chat through it is not available yet. Set `LOVEME_PROVIDER` (`claude`, `ovh`, `openrouter` or `mock`) before running to force one. Press Ctrl+C to close the app and stop the daemon started by the script.

## OpenRouter chat

The default provider is a local mock. To use the experimental `openrouter/free` provider, build first, then start the daemon from the repository root in an interactive Bash terminal:

```bash
cargo build -p lovemed -p loveme
(
  read -rs -p "OpenRouter API key: " OPENROUTER_API_KEY
  printf '\n'
  export OPENROUTER_API_KEY
  LOVEME_PROVIDER=openrouter ./target/debug/lovemed
)
```

The key is read without echo, passed to the daemon through the process environment, and held in memory. The subshell ends after the daemon stops. In another terminal from the same user session, run `./target/debug/loveme` to open the TUI. Stop the daemon with Ctrl+C in its terminal.

When OpenRouter is enabled, each chat request sends the current message and recent history from that conversation to OpenRouter, including earlier mock messages. The TUI shows the active provider before sending. Local tasks and memories remain in SQLite.

The provider requests `openrouter/free`, checks the model catalog for zero pricing, and sets zero price limits. Live behavior, rate limits, and the provider's routing and pricing guarantees have not been verified for this build. The TUI displays streamed responses and can request cancellation with Ctrl+K. A real provider request has not been tested.

## OVHcloud chat

To try the anonymous OVHcloud adapter, build and start the daemon from the repository root:

```bash
cargo build -p lovemed -p loveme
LOVEME_PROVIDER=ovh ./target/debug/lovemed
```

In another terminal in the same user session, run `./target/debug/loveme` to open the TUI. Stop the daemon with Ctrl+C in its terminal. This adapter uses `Qwen3.5-397B-A17B` and sends no API key.

Each chat request sends the current message and recent conversation history to OVHcloud, including earlier mock messages. The TUI displays the provider and transmission notice before sending. OVHcloud documents an anonymous limit of two requests per minute per IP and model, shared with other applications. This integration, service availability and costs have not been verified with a live request. [OVHcloud AI Endpoints documentation](https://docs.ovhcloud.com/en/guides/public-cloud/ai-machine-learning/ai-endpoints-getting-started)

### Settings

On first launch the desktop app asks for your language (English or Spanish, English by default), then for your name and your companion's name (default "Loveme"), its gender, your own gender and a mode. All of it can be changed later in **Settings**, together with the connection and the reply language. Companion settings and per-provider model choices are stored in `settings.json` in the data directory.

Models are never limited to a built-in list: type any model id for the Claude CLI or OVHcloud and it is used exactly as written. Claude defaults to its smallest model (`haiku`) until you choose another. OpenRouter keeps a fixed free model because its adapter verifies free pricing.

Languages are files in `apps/desktop/src/locales/*.json`; copy `en.json`, translate the values and set `_name`, and the language appears in the pickers with no code change. A test checks that every locale defines exactly the same keys and placeholders as English. The terminal interface and the daemon's own error messages are still English.

### Claude CLI (your own subscription)

If you already use the `claude` CLI signed in to your own account, Loveme can chat through it without handling any credentials:

```bash
LOVEME_PROVIDER=claude ./target/debug/lovemed
```

Each chat request runs `claude -p` in text-only mode: all built-in tools, MCP servers, slash commands and user settings are disabled, so a chat turn cannot read or change files. The current message, recent conversation history and profile preferences are sent to Anthropic under your own account and count against your plan limits. Loveme never reads or stores Claude credentials; sign-in stays with the CLI. Review Anthropic's current terms for your plan before relying on this.

## License

MIT. See [LICENSE](LICENSE).
