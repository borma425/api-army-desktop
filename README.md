# API Army

API Army is an open-source desktop connector for the Borminto API Army service. It opens Claude Code in a dedicated Antigravity profile and routes model requests through your application or group key. The interface supports Egyptian Arabic and English.

## Use

1. Install Antigravity and the official Claude Code extension, version 2.1.242 or later.
2. Connect with an API Army application or group key. Saving it in the system credential store is optional.
3. Choose a group and a text model. Open Claude Code to switch between all text models available to that key. Run the compatibility check to verify a specific model’s tool calls.
4. Complete Antigravity’s first-run setup if prompted, then open its Claude Code panel. Keep API Army open during the session. Use **Stop connection** to revoke the local session.

The compatibility check makes two short requests through your key. Models from outside the Claude family are labeled experimental. The selected group takes precedence for shared model IDs, then the first group by API name. The API currently sends its text after the upstream answer finishes. The connector supports text and client tool calls and has its own MIT license. Claude Code, Antigravity, and the API service have their own licensing and access requirements.

## Build from source

Use Node.js 22.12 or newer, stable Rust, and the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
npm ci
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
npm run tauri -- build
```

For the Linux x86_64 build the Ubuntu 22.04 environment is defined in [scripts/Dockerfile.linux](scripts/Dockerfile.linux). Use `npm run tauri -- build --bundles deb,appimage` in that environment. Test Windows and macOS builds on their target operating systems.

## License

[MIT](LICENSE). Cairo and Manrope are distributed under their own SIL Open Font Licenses.
