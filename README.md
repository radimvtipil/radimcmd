# <img src="assets/radimcmd.svg" width="32" height="32" align="absmiddle" alt="radimcmd icon" /> radimcmd

A lightweight, cross-platform dual-pane file manager written in Rust, inspired by **Norton Commander** and **Total Commander**.

## Screenshots

### Native Desktop GUI (`radimcmd-gui`)
![radimcmd GUI screenshot](assets/screenshot-gui.png)

### Terminal UI (`radimcmd-tui`)
![radimcmd TUI screenshot](assets/screenshot-tui.png)

## Workspace Structure

- `crates/core` (`radimcmd-core`) — Shared cross-platform filesystem engine (directory listing, sorting, marking + recursive folder sizes, drive/mount switcher, safe copy/move with cross-device fallback, rename, mkdir, symlink-safe delete, Text/Hex viewer, UTF-8 Notepad editor buffer, OS clipboard, pure-Rust `.zip`/`.7z`/`.rar` archive engine).
- `crates/tui` (`radimcmd-tui`) — Norton Commander–style terminal UI built with `ratatui` + `crossterm`.
- `crates/gui` (`radimcmd-gui`) — Total Commander–style native desktop GUI built with `eframe` / `egui` (`glow` OpenGL backend) reusing `radimcmd-core`.

## Building & Running

```bash
# Run the terminal UI (TUI)
cargo run -p radimcmd-tui

# Run the native desktop GUI
cargo run -p radimcmd-gui

# Or open specific left / right directories
cargo run -p radimcmd-gui -- /path/left /path/right

# Build optimized release binaries (both TUI and GUI)
cargo build --release --workspace
./target/release/radimcmd-tui
./target/release/radimcmd-gui
```

Works on **Linux**, **macOS**, and **Windows** (`cargo build --release`).

## Keyboard Shortcuts

| Key | Action |
|---|---|
| `Tab` | Switch active panel |
| `↑` / `↓` (or `k` / `j`) | Move cursor |
| `PgUp` / `PgDn` / `Home` / `End` | Page / jump to top or bottom |
| `Enter` | Open directory |
| `Backspace` | Go to parent directory |
| `Space` / `Insert` | Mark / unmark item (`Esc` clears marks / filter) |
| `/` | Quick-filter active panel live (`Enter` keep, `Esc` clear) |
| `F1` / `?` | Help overlay |
| `F2` / `Shift+F6` / `r` | Rename item |
| `F3` | Built-in file viewer (Text & Hex `F4`/`X`, Wrap `W`, Lines `L`, Search `/` + `n`/`N`, Select `Shift+Arrows`/mouse + `Ctrl+C` Copy, Edit `E`) |
| `F4` | Built-in Notepad-style editor (`Shift+Arrows`/mouse select, `Ctrl+C`/`X`/`V` clipboard, `Ctrl+S` save, `Ctrl+Z`/`Y` undo/redo, `Ctrl+A` select all, `Ctrl+F` find) |
| `Shift+F4` / `n` | Create & edit a new file in the built-in editor |
| `Ctrl+E` | Open file in external `$VISUAL` / `$EDITOR` (`nano`/`vim`/`notepad`) |
| `F5` | Copy selected item(s) to opposite panel |
| `F6` | Move selected item(s) to opposite panel |
| `F7` | Create directory (supports nested paths like `a/b`) |
| `F8` / `Delete` | Delete selected item(s) (with confirmation) |
| `Alt+F5` / `p` | Pack selected files/folders to `.zip` or `.7z` (optional AES-256 password, `F2` toggles `.zip`/`.7z`) |
| `Alt+F9` / `u` | Unpack `.zip`, `.7z`, `.rar` (supports passwords & split volumes `.zip.001`, `.7z.001`, `.part1.rar`, `.r00`) |
| `F9` / `Ctrl+U` | Swap left and right panels |
| `Alt+F1` / `Alt+F2` / `d` | Switch drive / mount point (Left / Right / Active panel; also opens on `Backspace` at drive root) |
| `.` / `Ctrl+H` | Toggle hidden files |
| `s` | Cycle sort mode (`Name ↑/↓`, `Size ↓`, `Date ↓`) |
| `=` | Sync opposite panel to active directory |
| `~` | Jump to home directory |
| `Ctrl+R` | Refresh both panels |
| `F10` / `q` | Quit |

Mouse click, double-click (open directory), and scroll wheel are also supported.

## Testing

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## License & Third-Party Notices

`radimcmd` is licensed under the MIT License. RAR archive extraction uses `unrar-rs`:

> UnRAR source code may be used in any software to handle RAR archives without limitations free of charge, but cannot be used to develop RAR (WinRAR) compatible archiver and to re-create RAR compression algorithm, which is proprietary. Distribution of modified UnRAR source code in separate form or as a part of other software is permitted, provided that full text of this paragraph, starting from "UnRAR source code" words, is included in license, or in documentation if license is not available, and in source code comments of resulting package.
