<div align="center">
  <img src="src-tauri/icons/128x128@2x.png" width="108" height="108" alt="">
  <h1>API Army</h1>
  <p><strong>Run models from your API Army account in supported coding tools.</strong></p>
  <p>Check model compatibility, manage integrations, and review usage from one desktop app.</p>
  <p>
    <a href="https://github.com/borma425/api-army-desktop/releases/latest/download/API-Army-Windows-x64-setup.exe"><img src=".github/media/windows-download.png" width="188" height="55" alt="Download the Windows x64 installer"></a>
    <a href="https://github.com/borma425/api-army-desktop/releases/latest/download/API-Army-Linux-x64.deb"><img src=".github/media/linux-download.png" width="188" height="55" alt="Download the Linux x64 Debian package"></a>
  </p>
  <p>
    <a href="https://github.com/borma425/api-army-desktop/releases/latest/download/API-Army-Linux-x64.AppImage">Linux AppImage</a> ·
    <a href="https://github.com/borma425/api-army-desktop/releases/latest">Release notes</a> ·
    <a href="LICENSE">MIT license</a>
  </p>
</div>

![The API Army Models tab shows compatible models from Anthropic, Google, and OpenAI in a demo workspace.](.github/media/models.png)

The screenshots show a demo workspace. Your catalog depends on the models available to your API Army key.

## Get started

1. Download the installer for your system. On Linux, use the Debian package on Debian or Ubuntu, or make the AppImage executable and open it.
2. Connect an API Army application or group key. You can save the key in your system credential store or use it for the current session.
3. In **Models**, choose a default model and group. In **Integration**, turn on the tool you use.
4. Start a new session in that tool. Reload an open editor or restart an open client so it picks up the connection.

## Coding integrations

| Tool | Where you can use it |
| --- | --- |
| Claude Code | Terminal and supported editor extensions, including VS Code |
| Codex | Desktop, terminal, and supported editor extensions |

API Army applies the selected integration to local clients that use their standard configuration. Keep API Army open while connected. Turn a switch off to restore that tool’s original settings, then start a new session.

![The API Army Integration tab shows independent Claude Code and Codex switches, along with usage and settings.](.github/media/integrations.png)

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
