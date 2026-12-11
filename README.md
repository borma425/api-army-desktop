# API Army

API Army is an open-source desktop connector for Borminto. It routes Claude Code requests through your API Army application or group key and supports the standalone Claude Code CLI and the official Antigravity extension.

## Use

1. On Windows or Linux, install the Claude Code CLI, or install Antigravity with the official Claude Code extension version 2.1.242 or later.
2. Connect with an API Army application or group key. Saving it in the system credential store is optional.
3. Choose a group and a text model. Open Claude Code to switch between all text models available to that key. Run the compatibility check to verify a specific model’s tool calls.
4. Keep API Army open during the session. Use **Stop API Army** to close the local connection. **Stop & open standard session** opens Claude Code or Antigravity in its normal profile, where you can resume previous sessions or sign in with Claude.

## Updates

API Army checks for updates at startup and while it runs. Select **Update to** to install a signed update and restart from Windows NSIS, Linux AppImage, or Linux Debian packages beginning with version 0.2.2. Debian installs may request administrator approval. Release builds and their signed update manifest are published through GitHub Releases.

The compatibility check makes two short requests through your key. Models from outside the Claude family are labeled experimental. The selected group takes precedence for shared model IDs, then the first group by API name. The API currently sends its text after the upstream answer finishes. The connector supports text and client tool calls and has its own MIT license. Claude Code, Antigravity, and the API service have their own licensing and access requirements.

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
