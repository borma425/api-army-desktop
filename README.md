<div align="center">
  <img src="src-tauri/icons/128x128@2x.png" width="108" height="108" alt="">
  <h1>API Army</h1>
  <p><strong>Run API Army models inside your coding tool’s native harness.</strong></p>
  <p>Use your models in Claude Code and Codex, or call the API directly from the apps you build.</p>
  <p>
    <a href="https://github.com/borma425/api-army-desktop/releases/latest/download/API-Army-Windows-x64-setup.exe"><img src=".github/media/windows-download.png" width="188" height="55" alt="Download the Windows x64 installer"></a>
    <a href="https://github.com/borma425/api-army-desktop/releases/latest/download/API-Army-Linux-x64.deb"><img src=".github/media/linux-download.png" width="188" height="55" alt="Download the Linux x64 Debian package"></a>
  </p>
  <p>
    <a href="https://github.com/borma425/api-army-desktop/releases/latest/download/API-Army-Linux-x64.AppImage">Linux AppImage</a> ·
    <a href="https://github.com/borma425/api-army-desktop/releases/latest">Release notes</a> ·
    <a href="https://borminto.com/login">Sign in to Borminto</a>
  </p>
</div>

![The API Army Models tab shows compatible models from Anthropic, Google, and OpenAI in a demo workspace.](.github/media/models.png)

The Models screenshot shows a demo workspace. Your catalog depends on the models available to your API Army key.

## Get started

1. Download the installer for your system. On Linux, use the Debian package on Debian or Ubuntu, or make the AppImage executable and open it.
2. Open the API Army dashboard in Borminto and create an application or group key. In the desktop app, connect that key. You can save it in your system credential store or use it for the current session.
3. In **Models**, choose a default model and group. In **Integration**, turn on the tool you use.
4. Start a new session in that tool. Reload an open editor or restart an open client so it picks up the connection.

## Run models in Claude Code and Codex

API Army routes requests from the tool’s own harness to your selected models. You keep the native model picker, sessions, tool calls, and approval prompts.

| Tool | Where you can use it |
| --- | --- |
| Claude Code | Terminal and the Claude Code extension in supported editors, including VS Code and Antigravity |
| Codex | Desktop, terminal, and supported editor extensions |

API Army applies the selected integration to local clients that use their standard configuration. Keep API Army open while connected. Turn a switch off to restore that tool’s original settings, then start a new session.

On Windows, turn on **Claude Code** and choose **Open Claude Code**. API Army can reopen a supported editor with the extension installed or open the CLI in a new terminal. Save your work if the editor asks before closing. The CLI uses the API Army connection for the new session.

Codex loads the custom catalog when it starts. After API Army updates the catalog, quit and reopen Codex and start a new local chat. You can also select a model in API Army and choose **Set as Codex default** for new chats.

![The API Army Integration tab shows independent Claude Code and Codex switches, along with usage and settings.](.github/media/integrations.png)

### OpenAI Astra in Claude Code

With the **Claude Code** integration on, start a new Claude Code session and choose `openai/gpt-6.2-astra` in the model picker if it’s available to your key. Claude Code runs the tools in your workspace, and API Army sends the model requests to Astra.

![Claude Code reads cli-check.txt with the Read tool. The composer shows openai/gpt-6.2-astra at High reasoning effort.](.github/media/claude-code-astra-high.png)

*GPT-6.2 Astra at High effort reads a test file and returns its contents inside Claude Code.*

### Choose a reasoning level

Reasoning effort controls how much work a model can put into a reply. Lower levels usually respond sooner and use fewer reasoning tokens. Higher levels give the model more room to work through a problem and can take longer or use more tokens.

| Level | When to try it |
| --- | --- |
| **Low** | Quick questions and small, straightforward edits |
| **Medium** | Everyday coding tasks |
| **High** | Debugging or changes across several files |
| **Extra High** (`xhigh`) | Hard bugs and tasks with several dependencies |
| **Maximum** (`max`) | The most demanding tasks, on models that offer it |

- In **Codex**, select a model, then choose its reasoning level in the composer.
- In **Claude Code**, use the effort picker when your editor shows it, or run `/effort` in a Claude Code terminal session. [Claude Code effort settings](https://code.claude.com/docs/en/model-config#adjust-effort-level)

The options depend on the client, model, and API Army group. API Army forwards the level when the selected route supports it. [OpenAI reasoning guide](https://developers.openai.com/api/docs/guides/reasoning)

## Use the API in your own apps

Use API Army as one OpenAI-compatible provider for client apps, chatbots, and backend automations. Group your model sources in the Borminto dashboard and call every group available to your application key through `https://borminto.com/api/v1`. Keep the key on your backend and use model IDs returned by `GET /api/v1/models`. [API quickstart](https://docs.borminto.com/quickstart)

**Use OpenRouter as a backup source.** Add OpenRouter as an OpenAI-compatible source in the same group using your OpenRouter API key. Put its source ID after your primary sources in `provider.order`. Leave `provider.allow_fallbacks` enabled. When a primary source reaches its limit or rejects a request in a way that permits fallback, API Army can try OpenRouter within that request. Your app keeps using the same API Army key. The response’s `provider` field identifies the source that answered. [Routing guide](https://docs.borminto.com/api-army/routing)

**Cover outages and API Army key limits.** In your backend, configure a direct OpenRouter fallback with its own key for eligible outages or an exhausted API Army allowance. Choose a backup model with the capabilities your app needs and send yourself an email when the fallback activates. Set a spending cap in OpenRouter to control backup costs.

## Models, usage, and logs

- **Models** shows the text models available to your key that passed response and tool-call checks. Checks use requests from your key’s allowance. API Army checks for catalog changes while an integration is active.
- **Estimated session cost** uses reported token counts and public reference prices. Models with unknown prices are marked **Unpriced**. **Key usage** shows the usage and limits reported for your key.
- **Logs** shows recent integration requests and compatibility checks, with request IDs when available.

## App updates

API Army checks for updates at startup and periodically while open. Use **Updates** from any tab to check manually. When a release is available, review **What’s new**, then install the signed update or choose **Later**. Debian installations may ask for administrator approval.

## Build from source

Use Node.js 22.12 or newer, stable Rust, and the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
npm ci
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
npm run tauri -- build --no-bundle
```

The desktop UI is in [`src/`](src), and the native integrations and local gateways are in [`src-tauri/`](src-tauri). The [release workflow](.github/workflows/release.yml) packages signed Windows and Linux builds and carries the version notes into the desktop updater. Put user-facing changes in the annotated version tag or the GitHub release draft.

For a local unsigned package, disable `bundle.createUpdaterArtifacts` in your Tauri build config. The [Linux build container](scripts/Dockerfile.linux) uses Ubuntu 22.04.

## Project links

[Report an issue](https://github.com/borma425/api-army-desktop/issues) · [Browse releases](https://github.com/borma425/api-army-desktop/releases) · [MIT license](LICENSE)

Manrope is distributed under the SIL Open Font License.
