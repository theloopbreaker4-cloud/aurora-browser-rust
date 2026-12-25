<div align="center">
  <img src="brand.svg" width="120" height="120" alt="Aurora Browser"/>
  <h1>Aurora Browser</h1>
  <p>A lightweight, fast browser built with Rust — WebView2 and Servo engine support.</p>

  ![Version](https://img.shields.io/badge/version-0.2.0-blue)
  ![Platform](https://img.shields.io/badge/platform-Windows-lightgrey)
  ![License](https://img.shields.io/badge/license-MIT-green)
</div>

## Features

- Dual rendering engine — **WebView2** (default) or **Servo** (`--engine=servo`)
- Tabbed browsing with keyboard shortcuts
- Bookmark bar with quick access
- New tab portal with aurora background animation
- Address bar with search integration
- Find on page (`Ctrl+F`)
- Zoom (`Ctrl+=` / `Ctrl+-`)
- Fullscreen mode (`F11`)
- Developer Tools (`F12`)
- History, Downloads, Bookmarks pages
- Settings: language, search engine, startup, privacy
- Localization: English, Russian
- Dark theme with aurora aesthetic

## Built With

- [Rust](https://www.rust-lang.org/)
- [wry](https://github.com/tauri-apps/wry) — Cross-platform WebView (WebView2 backend)
- [tao](https://github.com/tauri-apps/tao) — Cross-platform windowing
- [Servo](https://servo.org/) — Experimental Rust browser engine (optional)
- [serde](https://serde.rs/) — Serialization

## Requirements

- Windows 10/11 x64
- [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (preinstalled on Windows 11)
- [Rust](https://rustup.rs/) via rustup — the exact toolchain is pinned in `rust-toolchain.toml` and installs itself
- Visual Studio Build Tools with the **Desktop development with C++** workload
- For the Servo engine only: [LLVM](https://github.com/llvm/llvm-project/releases) (clang / libclang) and Python 3 on `PATH`

```powershell
winget install Rustlang.Rustup Microsoft.VisualStudio.2022.BuildTools LLVM.LLVM Python.Python.3.12
```

## Build

```bash
git clone --recursive https://github.com/theloopbreaker4-cloud/AuroraBrowserRust
cd AuroraBrowserRust

# WebView2 engine only (fast)
cargo build --release
./target/release/aurora.exe

# With the Servo engine (~15-20 min first time)
cargo build --release --features servo-engine
./target/release/aurora.exe --engine=servo
```

`--recursive` is required even for a WebView2-only build: Cargo must be able to
read the optional Servo dependency in `vendor/servo`. The submodules are shallow
(latest commit only). If you cloned without it, or just want everything checked:

```powershell
./setup.ps1        # verifies tools, fetches submodules
```

Nothing else needs configuring:

- `.cargo/config.toml` is committed and uses only relative paths
- `Cargo.lock` is committed, so every machine builds the same dependency versions
- SpiderMonkey is downloaded prebuilt (no MozillaBuild needed)
- the ANGLE DLLs Servo needs at runtime are in `assets/angle` and are copied next to the exe by `build.rs`

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+T` | New tab |
| `Ctrl+W` | Close tab |
| `Ctrl+L` | Focus address bar |
| `Ctrl+F` | Find on page |
| `Ctrl+P` | Print |
| `Ctrl+=` | Zoom in |
| `Ctrl+-` | Zoom out |
| `Ctrl+0` | Reset zoom |
| `F11` | Fullscreen |
| `F12` | Developer tools |
| `Ctrl+1–9` | Switch to tab N |

## Configuration

`config.json` is created automatically on first run in the same directory as the executable.

`bookmarks.json` — add your bookmarks:
```json
{
  "YouTube": "https://youtube.com",
  "GitHub": "https://github.com"
}
```

## How this project is made

This project is my experiment in browser-building. I started it, drive the
product direction, make all architectural decisions, and do the testing.

I use Claude AI as an assistant — roughly 30–40% of the work, mostly for
testing, code review, and speeding up implementation of well-defined tasks.
All direction, verification, and final calls are mine.

I'm writing this openly because transparency matters more than the impression
it makes.

## License

MIT
