# API Army

API Army is an open-source desktop connector for Borminto. It connects Claude Code and Codex to models available through your API Army application or group key.

## Use

1. Install Claude Code or Codex on Windows or Linux. Use the official terminal client, a supported editor extension, or the Codex desktop client.
2. Connect with an API Army application or group key. Saving it in the system credential store is optional.
3. Open **Integration** and turn on **Claude Code** or **Codex**. API Army applies the selected integration to local clients that use their standard configuration. Choose a model before enabling the switch to set an initial default.
4. Start a new session in your usual client. Reload an open editor window or restart an open Codex client to load the settings. Use its model picker to switch among verified models.
5. Keep API Army open while using the connection. Turn off a switch to restore that tool’s original settings, then start a new session.

Claude Code uses the current user’s shared CLI settings and discovers official extensions in supported editors, including VS Code and VS Code Insiders. Each switch works independently. API Army checks for catalog changes every 15 minutes while an integration is enabled, using short requests from your key’s allowance.

## Updates

API Army checks for updates at startup and while it runs. The **Updates** button is available from every tab. When a release is available, review **What’s new** and choose **Install update** or **Later**. Signed updates work with Windows NSIS, Linux AppImage, and Linux Debian packages. Debian installs may request administrator approval.

The release workflow copies the GitHub release notes into the app’s update manifest. Put user-facing changes in the annotated version tag or the GitHub release draft.

Each model check makes up to two short requests through your key. For shared model IDs, API Army prefers the selected group when it has a verified route. The API currently sends its text after the upstream answer finishes. The connector supports text and client tool calls and has its own MIT license. Claude Code, Codex, and the API service have their own licensing and access requirements.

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
