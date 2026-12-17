<h1 align="center">
  <img src="packaging/logo.png" width="144" height="144" alt=""><br>
  ebb
</h1>

<p align="center">Your AI coding quota, in the macOS Menu Bar.</p>

<p align="center">Version <strong>26.3.1</strong> · <a href="https://github.com/minhntothex/ebb/releases">Releases</a></p>

**ebb** shows the **5-hour and weekly quota** of **Claude Code**, **OpenAI Codex** and **Antigravity CLI (`agy`)**, so you know how much is left without opening any of them. It is a small native app written in Rust and AppKit, with no Electron or WebView and no Dock icon.

```text
65/72  43/31  –/94
```

Each pair is `5h/weekly` for one provider, remaining percent by default. `–` means there is no current data for that window.

## Features

- **Menu Bar numbers.** One color per provider: Claude (amber), Codex (mint), Agy (sky blue). Show remaining or used percent, both windows or only 5h for notched MacBooks, in the provider order and color theme you pick.
- **Critical highlight.** A window at or below the critical threshold turns red.
- **Dropdown.** Aligned rows with reset countdowns and last update time, recalculated when you open the menu.
- **Notifications.** Warning (20% remaining) and critical (5%) alerts, plus an optional alert when a low window resets.
- **Instant updates.** ebb watches its cache files and `config.json`, so changes show up without a restart.
- **No tokens spent.** ebb never sends a model request to read your quota.
- **Scriptable.** `ebb status` prints quota for tmux, SketchyBar, Raycast, Starship or your own scripts.

## Install

Requires **macOS 13 Ventura or later** and at least one of Claude Code, OpenAI Codex or Antigravity CLI, signed in.

### Download

1. Download `ebb-26.3.1-macos-universal.dmg` (or `.zip`) from [GitHub Releases](https://github.com/minhntothex/ebb/releases). It runs on Apple Silicon and Intel.
2. Drag **`Ebb.app`** into `/Applications`.
3. Releases are ad-hoc signed. If Gatekeeper blocks the first launch, clear the quarantine attribute once:

   ```bash
   xattr -dr com.apple.quarantine /Applications/Ebb.app
   open /Applications/Ebb.app
   ```

Each release also attaches an `ebb.rb` Homebrew Cask, generated from [`packaging/homebrew/ebb.rb`](packaging/homebrew/ebb.rb).

### Build from source

Needs a Rust toolchain with edition 2024.

```bash
git clone https://github.com/minhntothex/ebb.git
cd ebb
cargo build --release
./scripts/package-app.sh --no-build
cp -R dist/Ebb.app /Applications/
open /Applications/Ebb.app
```

## Usage

### 1. Connect your providers

| Provider | Where the quota comes from | What you do |
| --- | --- | --- |
| Codex | ebb asks `codex app-server` on every refresh | Nothing |
| Claude Code | The `statusLine` payload of active sessions | Enable the integration |
| Antigravity CLI | The `statusLine` payload of active sessions | Enable the integration, then turn on **Settings → Show Agy** (off by default) |

Enable an integration from **Settings → Integrations**, which previews the change before applying it, or from the terminal:

```bash
# Preview
/Applications/Ebb.app/Contents/MacOS/ebb setup-claude-statusline
/Applications/Ebb.app/Contents/MacOS/ebb setup-agy-statusline

# Apply
/Applications/Ebb.app/Contents/MacOS/ebb setup-claude-statusline --apply
/Applications/Ebb.app/Contents/MacOS/ebb setup-agy-statusline --apply
```

Applying makes a timestamped backup and keeps your existing status line command running. Claude and Agy numbers only update while their sessions are active.

### 2. Use the menu

| To | Choose |
| --- | --- |
| Update now | **Refresh Now** |
| Change how often ebb refreshes | **Settings → Refresh Interval** |
| Show or hide a provider | **Settings → Show Claude / Show Codex / Show Agy** |
| Change what the numbers mean or how they look | **Settings → Display**, **Provider Order**, **Color Theme** |
| Set up alerts | **Settings → Low Quota Alerts** |
| Start ebb when you log in | **Settings → Launch at Login** |
| Look for a new version | **Settings → Check for Updates…** |

A hidden provider sends no alerts.

### Command line

```bash
/Applications/Ebb.app/Contents/MacOS/ebb status                # plain text
/Applications/Ebb.app/Contents/MacOS/ebb status --json         # JSON
/Applications/Ebb.app/Contents/MacOS/ebb status --json --live  # poll Codex first
```

### Configuration

Settings live in `~/Library/Application Support/Ebb/config.json` (**Settings → Open Config Folder**). Edits apply without a restart.

```json
{
  "refresh_interval_seconds": 60,
  "show_claude": true,
  "show_codex": true,
  "show_agy": false,
  "show_reset_time": true,
  "display_metric": "remaining",
  "menu_bar_windows": "both",
  "highlight_critical": true,
  "provider_order": ["claude", "codex", "agy"],
  "color_theme": "default",
  "provider_colors": {
    "agy": { "dark": "#7EB6FF", "light": "#1D5FD6" }
  },
  "alerts_enabled": true,
  "alert_warning_threshold": 20,
  "alert_critical_threshold": 5,
  "notify_on_refresh": true,
  "launch_at_login": false,
  "codex_path": "/optional/path/to/codex"
}
```
