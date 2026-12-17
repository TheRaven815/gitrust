<div align="center">

<img src="docs/logo.png" alt="GitRust Logo" width="84" />

# GitRust

**A GPU-accelerated, pure-Rust native desktop Git & GitHub client built with [GPUI](https://www.gpui.rs/).**

[![CI](https://github.com/TheRaven815/gitrust/actions/workflows/ci.yml/badge.svg)](https://github.com/TheRaven815/gitrust/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust 1.99+](https://img.shields.io/badge/Rust-1.99%2B%20(Edition%202024)-orange.svg)](https://www.rust-lang.org/)
[![Zero Unsafe](https://img.shields.io/badge/unsafe-forbid-brightgreen.svg)](Cargo.toml)
[![Platform](https://img.shields.io/badge/Platform-Windows%20x64-0078D6.svg)](.github/workflows/release.yml)

**English** · [Türkçe](README.tr.md)

<br />

<img src="docs/screenshots/diff-changes.png" alt="GitRust — Working Changes and Syntax-Highlighted Split Diff Viewer" width="100%" />

</div>

---

## Overview

**GitRust** pairs a low-latency 120Hz+ GPU-rendered desktop cockpit with a headless, zero-`unsafe` Rust Git engine. Designed to eliminate Electron and WebView overhead, it delivers instant repository switching, smooth virtualized history browsing, rich syntax-highlighted diffs, first-class Git Worktrees, and native GitHub workflows in a single lightweight binary.

### Highlights

- **Pure Rust & GPU-Rendered:** Native desktop UI powered by GPUI — no Chromium, no Electron, no JS bundle overhead.
- **Zero `unsafe` Code:** Enforced workspace-wide via `unsafe_code = "forbid"` in [`Cargo.toml`](Cargo.toml).
- **Keyboard-First & Accessible:** Command Palette, quick switchers, deterministic focus-ring navigation, and WCAG AAA High-Contrast themes.
- **Live Bilingual UI:** Switch seamlessly between **English** and **Turkish** at runtime without restarting.
- **Offline-First & Predictable:** Non-locking Git status/history queries (`GIT_OPTIONAL_LOCKS=0`) and deterministic offline tests.

---

## Screenshots

<table>
  <tr>
    <td width="50%">
      <strong>Commit History &amp; Commit Inspector</strong><br />
      <sub>Vector commit graph, branch/tag sidebar, and streamlined commit inspector with quick actions and 2-line changed file rows.</sub>
      <br /><br />
      <img src="docs/screenshots/history-cockpit.png" alt="Commit History and Commit Inspector" width="100%" />
    </td>
    <td width="50%">
      <strong>Working Changes &amp; Split Diff Viewer</strong><br />
      <sub>Unified or Classic staging modes, commit composer, inline word-level diff emphasis, hunk staging, and interactive overview ruler.</sub>
      <br /><br />
      <img src="docs/screenshots/diff-changes.png" alt="Working Changes and Split Diff Viewer" width="100%" />
    </td>
  </tr>
  <tr>
    <td width="50%">
      <strong>Commit Diff &amp; Code Inspection</strong><br />
      <sub>Syntax-highlighted historical commit diffs with circuit-breaker guards, file-to-file navigation, and synchronized inspector selection.</sub>
      <br /><br />
      <img src="docs/screenshots/commit-diff.png" alt="Commit Diff Viewer" width="100%" />
    </td>
    <td width="50%">
      <strong>Settings, Themes &amp; Integrations</strong><br />
      <sub>Live theme &amp; language switching, WCAG AAA high contrast, auto-fetch, external editor/terminal detection, OS Vault accounts, and SHA-256 verified updates.</sub>
      <br /><br />
      <img src="docs/screenshots/settings.png" alt="Settings Panel" width="100%" />
    </td>
  </tr>
</table>

---

## Features

### Native Cockpit UI & Accessibility
- **3-Column Adaptive Layout:** Activity Rail, collapsible Sidebar, multi-tab Center Workspace (Log, Changes, Commit Diff, Files, PR / GitHub, Conflicts, Blame, Compare), and dockable/collapsible Commit Inspector.
- **Virtualized Lists:** Smooth scrolling through 10,000+ commits and files with minimal memory footprint.
- **Themes & High Contrast:** Live-switched **System**, **Dark**, and **Light** themes plus **WCAG AAA** High-Contrast Dark & Light modes (`Alt+Shift+H`).
- **Live Localization:** Built-in English (`en`) and Turkish (`tr`) interface with instant runtime switching and `GITRUST_LANG` startup override.

### Everyday Git & Diff Engine
- **Unified & Classic Staging Modes:** Toggle between single-step checkbox commits (GitHub Desktop style) and traditional Staged/Unstaged workflows, with per-hunk and per-block staging/discarding plus 1-click **Undo Last Commit**.
- **High-Performance Diff Viewer:** Split and Unified views, inline word-level diff emphasis, cubic-bezier bridge bands, interactive overview ruler, image diff preview, and accurate binary/large-file guards.
- **Circuit-Breaker Syntax Highlighting:** Asynchronous `syntect` highlighting with strict line-length, scope-depth, and time budgets so minified or huge files never stall the UI.
- **Smart Sync & Auto-Fetch:** One-click Pull that never asks (fast-forwards, auto-stashes overlapping edits, and merges diverged history — or rebases when `pull.rebase` is set), one-click Push for ordinary branches with a Smart Push review only for unusual targets, OID-locked `--force-with-lease`, push up to a specific commit, and debounced background auto-fetch.

### Commit Graph & Code Analysis
- **Vector Commit Graph:** High-DPI cubic-bezier lane rendering, paginated commit history, dimmed Conventional Commit prefixes, and structured search (`author:`, `branch:`, `path:`, `after:`, `before:`, SHA, keyword).
- **Deep Inspection:** Combined net diff across multiple selected commits, file history, line-by-line Git Blame, and arbitrary revision comparison.
- **Built-In Project Explorer:** Code viewer/editor with inline Git gutter diff, single-hunk revert, and rendered Markdown preview.

### Advanced Git & Multi-Repository Workflows
- **Multi-Repo Groups & Bulk Sync:** Organize repositories into collapsible SQLite-backed groups, discover nested repositories with symlink/junction loop protection, fetch every repository on startup, and run Fetch / Pull / Push across all repositories or a group with live per-row progress in the sidebar (bulk Pull only fast-forwards and skips diverged repositories).
- **First-Class Git Worktrees:** Create, lock/unlock, prune, remove, switch context in place, and run 1-click **Sync with Main Worktree**.
- **Conflict Resolution & Recovery:** Persistent in-progress operation banner (`Continue` / `Skip` / `Abort`) and built-in 3-way visual conflict resolver.
- **Power Operations:** Merge with commit preview, Visual Interactive Rebase (`pick` / `reword` / `squash` / `fixup` / `drop` + reorder), Cherry-Pick, Revert, and Reset (`soft` / `mixed` / `hard` / `keep`) with affected-file preview.
- **Layered Stash & Patch Shelf:** Inspect Staged/Unstaged/Untracked stash layers or keep independent patch shelves without touching `refs/stash`.
- **Repository Administration:** Manage Remotes (separate fetch/push URLs), Git LFS (`pull` / `fetch` / `prune`), and Git Submodules (`status` / `init` / `update` / `sync`).

### GitHub Integration
- **Flexible Authentication:** Sign in effortlessly with **Quick Sign-In** (auto-imports from `gh` CLI or Git Credential Manager), **Personal Access Token (PAT)**, or **OAuth Device Flow** — securely persisted in your OS Keyring (Windows Credential Manager, macOS Keychain, Linux Secret Service). Supports multiple accounts and GitHub Enterprise Server (GHES).
- **Pull Requests & Repositories:** Browse, filter, create (with `.github/PULL_REQUEST_TEMPLATE.md` auto-loading), and 1-click checkout Pull Requests (including fork PRs), clone from GitHub, publish local repos, sync forks, and monitor live GitHub Actions CI checks.

### Security & Integrity
- **Workspace-Wide Memory Safety:** `unsafe_code = "forbid"` across both `gitrust-core` and `gitrust-app`.
- **Automatic Secret Redaction:** Redacts credentials, tokens (`ghp_`, `github_pat_`, `Bearer`, `Basic`), and URL query secrets across logs, error surfaces, and remote URLs.
- **SHA-256 Verified Updates:** Built-in GitHub Releases update checker with pure-Rust FIPS 180-4 SHA-256 verification.

---

## Keyboard Shortcuts

GitRust uses platform-native modifiers (`Ctrl` on Windows/Linux, `Cmd` on macOS):

| Shortcut | Action |
| --- | --- |
| `Ctrl+Shift+P` | Open Command Palette |
| `Ctrl+O` | Quick Repository Switcher |
| `Ctrl+T` | Switch or Filter Branch |
| `Ctrl+K` | Focus Working Changes & Commit Composer |
| `Ctrl+L` | Focus Commit History Log |
| `Ctrl+Enter` | Commit Staged Changes |
| `Ctrl+Shift+Enter` | Commit & Push |
| `Ctrl+Shift+K` | Open Push Dialog |
| `Ctrl+B` | Detach / Attach Branches Column in Log |
| `Ctrl+\` | Toggle Left Sidebar |
| `Ctrl+1` .. `Ctrl+5` | Switch Sidebar Tabs (Repos, Changes, Worktrees, Stash/Shelf, PRs) |
| `Alt+Shift+H` | Toggle WCAG AAA High-Contrast Mode |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom In / Zoom Out / Reset UI Scale (100%) |
| `Tab` / `Shift+Tab` | Cycle Focus Between Cockpit Regions |
| `F2` | Rename Selected Branch or Item |
| `Esc` | Dismiss Overlay or Dialog |

---

## Architecture

```text
gitrust/
├── crates/
│   ├── gitrust-core/        # Headless pure-Rust Git engine, async worker, SQLite registry,
│   │                        # diff/highlight/analysis, GitHub API & auth, security, updater
│   └── gitrust-app/         # GPUI desktop cockpit shell, themes, a11y, keymaps, views & dialogs
├── docs/
│   └── screenshots/         # Application UI screenshots used in documentation
├── packaging/               # Packaging scripts (Windows MSI/NSIS/ZIP, plus macOS/Linux scripts)
└── .github/workflows/       # Windows x64 CI checks and tagged GitHub Release pipeline
```

| Crate | Responsibility |
| --- | --- |
| [`crates/gitrust-core`](crates/gitrust-core) | Pure-Rust Git CLI/engine abstraction, non-locking status & history loaders, diff parser, `syntect` highlighter, SQLite repository registry, GitHub REST/Auth client, secret redaction, and offline test suites. |
| [`crates/gitrust-app`](crates/gitrust-app) | Native GPUI desktop application shell, theme & high-contrast palettes, EN/TR localization, keyboard navigation, diff/graph/explorer/PR/settings views, and modal workflows. |

---

## Getting Started

### Prerequisites
- **Rust** `1.99` or newer (`edition = "2024"`)
- **Git** installed and available on `PATH`
- **Optional (Linux source builds only):** Wayland + X11 desktop libraries:
  ```bash
  sudo apt-get install -y pkg-config libssl-dev libfontconfig1-dev \
    libx11-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libvulkan-dev libdbus-1-dev libsecret-1-dev
  ```

### Build & Run

```bash
# Clone the repository
git clone https://github.com/TheRaven815/gitrust.git
cd gitrust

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

## Testing & Quality Gates

The test suite is fully offline and deterministic (backed by an embedded Git bundle fixture):

```bash
# Code formatting & strict pedantic lints
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Full workspace test suite (unit, integration, diff stress, edge cases, perf budgets)
cargo test --workspace

# Headless compilation & test verification
cargo check -p gitrust-app --no-default-features
cargo test --workspace --no-default-features

# Release performance budget benchmarks
cargo test --release -p gitrust-core --test integration perf_budgets -- --nocapture
```

---

## Packaging & Releases

CI and official GitHub Releases target **Windows x64** (`x86_64-pc-windows-msvc`):

- **Continuous Integration** ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)): Runs `rustfmt`, `clippy -D warnings`, headless checks, the full offline workspace test suite, and release build verification on `windows-latest`.
- **Automated Releases** ([`.github/workflows/release.yml`](.github/workflows/release.yml)): Pushing a version tag (`v*`) builds Windows x64 `.zip`, WiX `.msi`, and NSIS `.exe` installers via [`packaging/package-windows.ps1`](packaging/package-windows.ps1), generates a unified `SHA256SUMS.txt`, and publishes a GitHub Release.
- Additional source packaging scripts for macOS (`packaging/package-macos.sh`) and Linux (`packaging/package-linux.sh`) are also available in [`packaging/`](packaging/).

---

## License

Licensed under the [MIT License](LICENSE).
