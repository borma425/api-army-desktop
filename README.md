# API Army

API Army is an open-source desktop connector for Borminto. It routes Claude Code requests through your API Army application or group key and supports the standalone Claude Code CLI and the official Antigravity extension.

## Use

1. On Windows or Linux, install the Claude Code CLI, or install Antigravity with the official Claude Code extension version 2.1.242 or later.
2. Connect with an API Army application or group key. Saving it in the system credential store is optional.
3. Open **Integration** and turn on the **Claude Code** switch in its panel. API Army checks models with your key and lists only those that passed a response and tool round trip. You can select one model as the initial default.
4. Open Claude Code normally in a new terminal session or reopen Claude Code in Antigravity. Use the Claude Code model picker to switch among the verified models.
5. Keep API Army open while using the connection. Turn **Claude Code** off to restore your original settings, then start a new Claude Code session. Your sign-in and conversation data stay in their normal profile.

The switch applies to the current user’s default Claude Code configuration and the supported editors' default profiles. Managed policy and custom profiles can supply their own settings. While Claude Code is on, API Army checks for catalog changes every 15 minutes. It probes new models and retries models when due, using requests from your key’s allowance. Existing Claude Code windows may need to reopen the model picker or start a new session to see updated options.

## Updates

API Army checks for updates at startup and while it runs. Select **Update to** to install a signed update and restart from Windows NSIS, Linux AppImage, or Linux Debian packages beginning with version 0.2.2. Debian installs may request administrator approval. Release builds and their signed update manifest are published through GitHub Releases.

Each model check makes up to two short requests through your key. For shared model IDs, API Army prefers the selected group when it has a verified route. The API currently sends its text after the upstream answer finishes. The connector supports text and client tool calls and has its own MIT license. Claude Code, Antigravity, and the API service have their own licensing and access requirements.

## Build from source

Use Node.js 22.12 or newer, stable Rust, and the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
npm ci
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
npm run tauri -- build --no-bundle
```

For a local, unsigned package, pass a Tauri build config that disables `bundle.createUpdaterArtifacts`. Official Linux x64 and Windows x64 packages use the signed release workflow. The Linux build uses Ubuntu 22.04. The [Docker build environment](scripts/Dockerfile.linux) can also build Linux bundles.

## License

[MIT](LICENSE). Manrope is distributed under its own SIL Open Font License.
