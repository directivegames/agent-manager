# Developing agent-manager

## Layout

- `crates/agent-manager-core`: logic and storage, no UI.
- `app-spec.rs`: the names the updater and the packager share (`dg-update` and `dg-dist` from [dg-app-kit](https://github.com/directivegames/dg-app-kit)).
- `crates/agent-manager`: the GPUI app.
- `xtask`: `cargo xtask dist`, the installers (`dg-dist`).
- `platform/windows`, `platform/macos`: installer script, app bundle, and the `README.txt` that ships with each.

## Run

```powershell
cargo run -p agent-manager
```

Needs a stable Rust toolchain (edition 2024). On Windows, the MSVC build tools; on macOS, the Xcode command line tools.

## Test

```powershell
cargo fmt --all
```

```powershell
cargo clippy --workspace --all-targets --locked -- -D warnings
```

```powershell
cargo test --workspace --locked
```

## Environment variables

| Variable | What it does |
| --- | --- |
| `AGENT_MANAGER_HOME` | Folder for settings instead of the default (`%APPDATA%\agent-manager`, `~/Library/Application Support/agent-manager`). Use a temp folder for tests. |
| `AGENT_MANAGER_CHECK_UPDATES=1` | Makes a build that `cargo xtask dist` did not make look for updates. |
| `AGENT_MANAGER_FAKE_VERSION=0.0.1` | Pretends to be that version, to test an update against a real release. |
| `AGENT_MANAGER_DIST` | Set at build time by `cargo xtask dist`; turns on update checks. |
| `AGENT_MANAGER_SIGN` | Windows packaging: a command that signs one file (`signtool sign …`), run on the exe and on the setup. |

## Packages

`cargo xtask dist` builds the installer for the platform it runs on, in `target/dist/`:

- Windows: `agent-manager-<version>-windows-x64-setup.exe`. Needs [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`); `--no-installer` stops after staging `agent-manager.exe`.
- macOS: `agent-manager-<version>-macos-arm64.dmg`, from `platform/macos/bundle.sh`, for Apple silicon only.

The macOS app is signed with the organization's Developer ID, with the hardened runtime, and notarized: `cargo xtask dist` sends the app and then the disk image to Apple's notary service and staples the tickets to both. The release workflow takes the certificate and the notary account from organization secrets: `APPLE_CERTIFICATE` (the `.p12`, base64), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_TEAM_ID`, `APPLE_ID` and `APPLE_APP_SPECIFIC_PASSWORD`. A tag fails without them; other builds are signed ad hoc. To sign a local build the same way, set `SIGN_IDENTITY` to the identity's full name, and the three notary variables to notarize it. The Windows build is not code-signed, so SmartScreen warns on first start; its `README.txt` says how to open it anyway.

### App icon

The icons are `crates/agent-manager/resources/agent-manager.ico` (Windows exe and setup) and `agent-manager.icns` (macOS bundle). From a 1024×1024 `icon.png`, with Python and Pillow:

```powershell
python -c "from PIL import Image; icon = Image.open('icon.png'); icon.save('agent-manager.ico', sizes=[(n, n) for n in (16, 20, 24, 32, 40, 48, 64, 128, 256)]); icon.save('agent-manager.icns')"
```

### Agent marks

The marks in the tree are in `crates/agent-manager/assets/agents`, built into the binary by `OWN_ICONS` in `main.rs`. They are the colour SVGs of [Lobe Icons](https://github.com/lobehub/lobe-icons) (MIT, see `LICENSE.txt` there), from the `@lobehub/icons-static-svg` npm package. Codex uses OpenAI's knot (`openai.svg` there). It and Cursor's are one colour and are drawn in the text colour; the rest keep their own colours. A new agent needs its mark added there and in `agent_mark` in `app.rs`.

## GitHub Actions

- `ci.yml`, on every pull request and push to `main`: `cargo fmt --check`, then clippy with warnings as errors and the tests, on Windows and macOS.
- `release.yml`, on a `v*` tag (and by hand, or on pull requests that touch packaging): builds both packages and smoke-tests them as a user installs them: `--version`, the app started and still running, a self-update to the latest release, and on Windows the uninstaller. For a tag it then publishes a GitHub release with `SHA256SUMS.txt` and the notes from `CHANGELOG.md`. A tag with a hyphen (`v0.2.0-beta.1`) makes a pre-release. Compiled dependencies come from a cache that runs on `main` save (on a push that changes packaging or `Cargo.lock`, and every Monday so it does not expire); a tag can only read caches made on `main`.

## Releasing

1. Set `version` in `[workspace.package]` of `Cargo.toml`, and run `cargo check` so `Cargo.lock` follows.
2. Turn `## Unreleased` in `CHANGELOG.md` into `## <version> (<date>)`, written for users, from `git log v<previous>..HEAD`. It becomes the release notes; the release fails without it.
3. Commit, push, and wait for CI to pass.
4. Tag and push:

```powershell
git tag v0.1.0
```

```powershell
git push origin v0.1.0
```

To change a published release's notes: `gh release edit v<version> --notes-file <file>`.

## Updates

A build from `cargo xtask dist` asks GitHub for the latest release when it starts, every 6 hours, and when you click **Check for updates** in the status bar or Agent Manager > Check for Updates… on macOS (`dg-ui`'s `UpdateStatus` with `dg-update`; `recheck` in `app-spec.rs` changes the interval). A newer one shows in the status bar: **Update** downloads the installer for this platform and checks it against the release's `SHA256SUMS.txt`, then **Restart to update** checks it again and installs it. On Windows the downloaded setup runs silently in the same mode (just me or all users) and starts the app again; on macOS the app bundle is swapped for the one on the disk image. Only installed copies update themselves; others link to the release page. `agent-manager --update` does the same from the command line.

The check calls the GitHub API without a token, so it only finds releases of a **public** repository.

The contract between the updater and the release (change both sides together):

- Release assets are named `agent-manager-<version>-windows-x64-setup.exe` and `agent-manager-<version>-macos-arm64.dmg` (from `name` in `app-spec.rs`), with `SHA256SUMS.txt` in `sha256sum` format.
- The setup takes `/SILENT /SUPPRESSMSGBOXES /NORESTART /SP- /CURRENTUSER|/ALLUSERS [/RELAUNCH=yes]` and keeps its `AppId`. An installed copy has `unins000.exe` next to it.
- The disk image holds `agent-manager.app` at its root.
