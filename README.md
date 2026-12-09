# GitRust

[![CI](https://github.com/TheRaven815/gitrust/actions/workflows/ci.yml/badge.svg)](https://github.com/TheRaven815/gitrust/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust 1.85+](https://img.shields.io/badge/Rust-1.85%2B-orange.svg)](https://www.rust-lang.org/)
[![Zero Unsafe](https://img.shields.io/badge/unsafe-forbid-brightgreen.svg)](Cargo.toml)

**GitRust** is a GPU-accelerated, pure-Rust native desktop Git and GitHub client built on [GPUI](https://www.gpui.rs/). It pairs a low-latency 120Hz+ cockpit UI with a headless, zero-`unsafe` Git engine for fast everyday workflows, multi-repository management, and deep history inspection.

---

## Features

### Native Cockpit UI & Accessibility
- **GPU-Accelerated Desktop Shell:** 3-column adaptive layout (Activity Rail, Sidebar, Diff/Graph/Tool Workspace, Inspector Dock) with virtualized lists for 10,000+ rows.
- **Keyboard-First Navigation:** Global Command Palette (`Ctrl/Cmd+Shift+P`), Quick Repo & Branch Switchers (`Ctrl/Cmd+O`, `Ctrl/Cmd+B`), deterministic `Tab` / `Shift+Tab` focus-ring landmarks, and platform-native shortcut badges.
- **Themes & High Contrast:** Live-switched Light, Dark, and System themes plus WCAG AAA High-Contrast Dark & Light palettes (`Alt+Shift+H`).
- **Live Bilingual UI:** Built-in English (`en`) and Turkish (`tr`) localization with live switching and `GITRUST_LANG` startup override.

### Everyday Git & Diff Engine
- **Unified & Staging-Area Modes:** Switch seamlessly between single-step checkbox commits and traditional Staged/Unstaged workflows, with per-hunk and per-block staging/discarding and 1-click Undo Last Commit.
- **High-Performance Diff Viewer:** Split and Unified modes, cubic-bezier bridge bands, inline word-level diff emphasis, interactive overview ruler, image diff preview, and binary/large-file guards.
- **Safe Syntax Highlighting:** Asynchronous `syntect` highlighting with strict circuit breakers (line byte limits, scope-depth guards, and time budgets) to prevent stalls on minified or huge files.
- **Smart Sync & Auto-Fetch:** Pull strategy picker (Fast-Forward Only, Rebase + Autostash, Merge), Smart Push with outgoing commit preview, OID-locked `--force-with-lease`, push up to a specific commit, and debounced background auto-fetch.

### Commit Graph & Code Analysis
- **Vector Commit Graph:** High-DPI cubic-bezier lane rendering, paginated history, dimmed Conventional Commit prefixes, and structured search (`author:`, `branch:`, `path:`, `after:`, `before:`, SHA, keyword).
- **Multi-Commit & Revision Inspection:** Combined net diff across multiple selected commits, file history, line-by-line Git Blame, and arbitrary revision comparison.
- **Built-In Project Explorer:** Code viewer/editor with inline Git gutter diff, single-hunk revert, and rendered Markdown preview.

### Advanced Git & Multi-Repository Workflows
- **Multi-Repo Groups & Nested Discovery:** Organize repositories into collapsible SQLite-backed groups, discover nested repositories with junction/symlink loop guards, and run error-isolated batch fetch across groups or all repos.
- **First-Class Git Worktrees:** Create, lock/unlock, prune, remove, switch context in-place, and run 1-click **Sync with Main Worktree**.
- **Conflict Resolution & Recovery:** Persistent in-progress operation banner (`Continue` / `Skip` / `Abort`) and built-in 3-way visual conflict resolver.
- **Power Operations:** Merge with commit preview, Visual Interactive Rebase (`pick` / `reword` / `squash` / `fixup` / `drop` + reorder), Cherry-Pick, Revert, and Reset (`soft` / `mixed` / `hard` / `keep`) with affected-file preview.
- **Layered Stash & Independent Patch Shelf:** Inspect Staged/Unstaged/Untracked stash layers or store independent patch shelves without touching `refs/stash`.
- **Repository Administration:** Manage Remotes (separate fetch/push URLs), Git LFS (`pull` / `fetch` / `prune`), and Git Submodules (`status` / `init` / `update` / `sync`).

### GitHub Integration
- **Authentication & Accounts:** OAuth Device Flow and Personal Access Token (PAT) sign-in stored securely in the OS Keyring (Windows Credential Manager, macOS Keychain, Linux Secret Service), supporting multiple accounts and GitHub Enterprise Server (GHES).
- **Repositories, Forks & PRs:** Clone from GitHub, 1-click Publish, Fork sync, Pull Request browsing/filtering/creation (with `.github/PULL_REQUEST_TEMPLATE.md` auto-loading), 1-click local PR checkout (including fork PRs), and live GitHub Actions CI status badges.

### Security & Integrity
- **Zero `unsafe` Code:** Enforced workspace-wide via `unsafe_code = "forbid"`.
- **Secret Redaction:** Automatic redaction of credentials, tokens (`ghp_`, `github_pat_`, `Bearer`, `Basic`), and URL query secrets across logs, error messages, and remote displays.
- **Verified Updates:** Built-in GitHub Releases update checker with pure-Rust FIPS 180-4 SHA-256 verification.

---

## Architecture

```text
gitrust/
├── crates/
│   ├── gitrust-core/     # Headless pure-Rust Git engine, async runtime, SQLite registry,
│   │                     # diff/highlight/analysis, GitHub API, security, updater & tests
│   └── gitrust-app/      # GPUI desktop cockpit shell, themes, a11y, views & dialogs
├── packaging/            # Cross-platform packaging scripts (Windows, macOS, Linux)
└── .github/workflows/    # CI matrix and tagged cross-platform release workflows
```

---

## Getting Started

### Prerequisites
- **Rust** `1.85` or newer (`edition = "2024"`)
- **Git** installed and available on `PATH`
- **Linux only** (Wayland + X11 desktop libraries):
  ```bash
  sudo apt-get install -y pkg-config libssl-dev libfontconfig1-dev \
    libx11-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libvulkan-dev libdbus-1-dev libsecret-1-dev
  ```

### Build & Run

```bash
# Run the desktop application
cargo run -p gitrust-app

# Build an optimized release binary
cargo build --release -p gitrust-app

# Run headless CLI diagnostics (without GPUI)
cargo run -p gitrust-app --no-default-features
```

### Environment Variables
- `GITRUST_LANG` or `GITRUST_LOCALE` — Override startup UI language (`en` or `tr`).

---

## Testing & Quality Checks

The test suite is fully offline and deterministic (backed by an embedded Git bundle fixture):

```bash
# Formatting & strict pedantic lints
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Full workspace test suite (unit, integration, diff stress, edge cases, perf budgets)
cargo test --workspace

# Headless compilation & test verification
cargo check -p gitrust-app --no-default-features
cargo test --workspace --no-default-features

# Release performance budget benchmarks
cargo test --release -p gitrust-core --test perf_budgets -- --nocapture
```

---

## Packaging & Releases

Cross-platform packaging scripts are provided in [`packaging/`](packaging/):

| Platform | Script | Artifacts |
| --- | --- | --- |
| Windows (x64 / ARM64) | `packaging/package-windows.ps1` | `.zip`, WiX `.msi`, NSIS `.exe` + `.sha256` |
| macOS (ARM64 / x64) | `packaging/package-macos.sh` | Signed/notarized `.app` & `.dmg` + `.sha256` |
| Linux (x64) | `packaging/package-linux.sh` | `.tar.gz`, `.deb`, `.AppImage` + `.sha256` |

Pushing a version tag (`v*`) triggers [`.github/workflows/release.yml`](.github/workflows/release.yml) to build artifacts for all platforms, generate a unified `SHA256SUMS.txt`, and publish a GitHub Release.

---

## License

Licensed under the [MIT License](LICENSE).
