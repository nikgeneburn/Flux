<p align="center"><img src="logo.png" width="112" alt="Flux logo"></p>

<h1 align="center">Flux</h1>

<p align="center">A fast, keyboard-first file manager for Windows, written in Rust on raw Win32 and Direct2D.</p>

---

Flux is a native Windows file manager with a Win32 and Direct2D interface and no web view. The Windows package includes the archive library alongside `Flux.exe`, so you do not need a separate 7-Zip installation.

## Features

**Browsing**
- Tabs (drag to reorder, reopen closed, duplicate) and an optional dual-pane layout
- Session restore keeps one tab per folder in each pane and preserves the active folder, even when its saved tab was a duplicate.
- If Windows denies access to a folder, Flux offers to reopen it as administrator. Cancel to keep the current window. The normal and administrator sessions share saved tabs for the same Windows account, not administrator privileges. An ordinary app cannot use an elevated Flux window to run a command.
- Breadcrumb address bar with folder drop-downs, path autocomplete and history; drop files on any segment to move them there
- Details, List, Grid and Thumbnails views with sortable, resizable and configurable columns
- True folder sizes: the Size column shows everything inside each folder, computed in the background, cached on disk, verified with per-folder content hashes and kept current by a live change watcher
- Sidebar with collapsible Favorites, Recent and folder tree, plus drives with a blue-to-red usage bar
- Inspector panel with previews of images, text and binary files, folder sizes and quick actions
- Text previews with line numbers and a draggable scrollbar. Wrapped lines keep their original number.
- Open `.zip`, `.7z`, `.rar`, `.tar`, `.tar.gz` and `.tgz` in a tab. Browse and filter their contents without installing a separate archiver. Compatible unencrypted ZIPs retain Windows' existing editing support.
- **Extract selected** or **Extract all** writes into a folder you choose. If a destination name already exists, choose a different or empty folder; extraction does not silently merge trees or replace files.
- **Compress to archive** creates ZIP, 7z, TAR or TAR.GZ from selected files and folders. Choose 7z to encrypt filenames as well as contents. ZIP encryption protects file data but leaves names visible; its writer accepts passwords of up to 99 printable ASCII characters. TAR and gzip do not support passwords, so Flux offers encrypted 7z instead. RAR, including encrypted RAR, is read-only.

Archive creation and extraction stage data before making it visible at the destination. Choose a folder on a volume with persistent Windows permissions, such as NTFS. FAT and exFAT cannot provide private staging; extract to a local NTFS folder first, then copy the finished files if needed. Browsing `.tar.gz` or `.tgz` needs temporary space for the uncompressed TAR, up to 64 GiB.

**Finding things**
- Instant filter as you type, recursive search of subfolders with streamed results
- Command palette (Ctrl+K) for every command, and fuzzy "go to folder" (Ctrl+P)

**File operations**
- Copy, move, rename, new folder and new file, all undoable (Ctrl+Z / Ctrl+Y)
- Delete to the Recycle Bin by default; conflicts are never resolved by silent overwrite
- **Secure delete** overwrites supported local files and their data streams with zeros, ones and then random data. It reads back the random pass before deleting each item. Folders are processed recursively without following links. Canceling can leave a partly overwritten file; backups, snapshots and remapped SSD blocks can still retain copies. **Delete permanently** skips the Recycle Bin without overwriting.
- **What's using this file?** asks Windows Restart Manager which processes are using the selected regular files. After a sharing violation, use **Inspect file locks**, close the file in the reported app yourself, then review and retry the failed steps. Flux never ends another process. Windows cannot identify every holder.
- Cut, copy and paste with Explorer and other apps, and drag and drop in both directions
- Drop onto folders, breadcrumb segments, tabs and sidebar items to move or copy there; drop onto archives, programs and shortcuts to hand the files to them, as in Explorer
- Copy to or move to the other pane (F7 / F8)

**Right-click anywhere**
- Custom context menus for files, folder backgrounds, tabs, columns, breadcrumbs and sidebar items
- Hover over a menu action, toolbar button or Settings row for help before you click. The delete actions explain the difference between recycling, unlinking and overwriting.
- Copy the current folder path, or open it in Windows Terminal, PowerShell 7, Windows PowerShell or Command Prompt (whichever are installed)
- App actions from installed shell extensions (7-Zip, Git, Visual Studio, ShareX, Send to and others) are pulled into Flux's own menus with their icons and submenus, most-used first; show them directly or grouped under one entry in Settings
- Windows' full shell menu is one click away under "Show more options"

**Make it yours**
- Settings panel for every option, also stored as plain `Settings.ini`
- Every shortcut can be rebound in `Keybindings.ini`
- Dark, Light and System themes, custom themes as `.ini` files, three densities
- Optional animations and smooth scrolling

**Replaces File Explorer**
- One switch makes Flux open folders, drives and Win+E, including from other apps
- Folders opened from elsewhere become a new tab in the running window instead of a new process, or switch to the tab that already shows them
- "Show in folder" from browsers and other apps selects the file in Flux, and zip files open in Flux too
- Shares the File Explorer taskbar button, so it never adds a slot to a full taskbar
- Fully reversible: the original registry values are backed up and restored exactly

**Modules**
- Optional DLL plugins with a versioned C ABI, user approval and SHA-256 integrity checks
- Bundled: Developer Tools (hashes, Git status, hex preview), Duplicate Finder, Folder Compare, Batch Rename and Folder Index

**Reliability**
- Out-of-process crash reporter writes a minidump and a readable report with stack traces, registers, arguments and loaded modules
- Built-in performance overlay (F12) and command-line benchmarks
- Optional update check: when a new release is published on GitHub, Flux asks once, then downloads it, verifies its SHA-256 checksum, replaces the installation and restarts with your tabs restored

## Install

Requirements: Windows 10 or 11 (x64) and the [Rust toolchain](https://rustup.rs). The toolchain version is pinned in `rust-toolchain.toml`.

```powershell
git clone <this repository>
cd Flux
.\Package.ps1 -Install
```

This builds a release, installs it to `%LOCALAPPDATA%\Programs\Flux`, and registers Flux as the default file manager. To only build a package in `Distribution\Flux` without installing, run `.\Package.ps1`. Add `-Portable` to keep settings next to the executable.

The package includes the [7-Zip archive engine](https://github.com/ip7z/7zip/releases/tag/26.06), its licenses and its corresponding source. Keep `7z.dll` next to `Flux.exe`; no codec is downloaded on first use. Archive passwords are entered in a masked field and are not passed on a command line or written to Flux settings, session files or logs. As with other secrets used by a running process, process memory and crash dumps can contain sensitive data.

Installed release builds check GitHub for a newer release at most every 12 hours. **Update** installs it; **Not now** skips that version until the next one; **Never ask again**, or **Settings → Updates → Check for updates automatically**, turns the check off. **Check now** checks on demand.

To give folders back to File Explorer, turn off **Settings → Windows integration → Default file manager**, or run:

```powershell
& "$env:LOCALAPPDATA\Programs\Flux\Flux.exe" --unregister-shell
```

## Keyboard

| Action | Shortcut |
|---|---|
| Command palette | Ctrl+K, Ctrl+Shift+P |
| Go to folder | Ctrl+P, Ctrl+G |
| Filter or search | Ctrl+F, F3 |
| Edit address | Ctrl+L, Alt+D |
| Back, forward, up | Alt+Left, Alt+Right, Alt+Up or Backspace |
| New tab, close tab, reopen tab | Ctrl+T, Ctrl+W, Ctrl+Shift+T |
| Dual pane, switch pane | F9, Tab |
| Copy or move to other pane | F7, F8 |
| Views: Details, List, Grid, Thumbnails | Ctrl+1 to Ctrl+4 |
| Increase or decrease the interface scale | Alt+Plus, Alt+Minus |
| Reset the interface scale | Alt+0 |
| Rename, new folder | F2, Ctrl+Shift+N |
| Recycle, delete permanently | Delete, Shift+Delete |
| Undo, redo | Ctrl+Z, Ctrl+Y |
| Copy path | Ctrl+Shift+C |
| Open terminal here | Ctrl+` |
| Toggle hidden items, sidebar, inspector | Ctrl+H, Ctrl+B, Ctrl+I |
| Settings | Ctrl+, |
| Performance overlay | F12 |

All bindings live in `%APPDATA%\Flux\Keybindings.ini`. Reload with Ctrl+Shift+R.

Alt with **+** or **−** on the main keyboard or numeric keypad scales the entire Flux interface in 10% steps, from 70% to 200%. Small windows limit how far you can zoom in. Alt+0 restores the Windows display scale. Flux saves the chosen scale when you close the window.

Ctrl+Plus and Ctrl+Minus still change the item size in the active tab.

## Command line

```
Flux.exe [folder | archive | file]            browse a folder or supported archive; select other files
Flux.exe /select,<path>                       select the item in its containing folder
Flux.exe --new-window                         start a separate window
Flux.exe --register-shell | --unregister-shell
Flux.exe --benchmark <dir> [--iterations N] [--query Q] [--output F]
Flux.exe --bench-ui <dir> [--output F]
Flux.exe --generate <dir> [--count N]
```

## Performance

Release build, measured on a busy desktop (16 threads). Full methodology and budgets are in [Performance.md](Performance.md).

| | `C:\Windows\System32` (4,976 items) | Synthetic folder (200,000 items) |
|---|---|---|
| Enumerate | 3–5 ms | 53–98 ms |
| Sort by name | 1 ms | 11–14 ms |
| Filter | 0.2 ms | 3.5 ms |
| Scroll frame, median | 3–5 ms | 3–5 ms |
| Idle CPU | ~0 % | ~0 % once icons finish loading |
| Memory (working set) | 53 MB | 92 MB |

## Writing a module

A module is a DLL plus a `Module.ini` manifest in its own folder under `Modules\`. Modules are built with the `FluxSdk` crate in `Sdk/`:

```rust
use FluxSdk::{ExportModule, Host, Invocation, Module, Outcome};

struct Hello;

impl Module for Hello {
    fn Invoke(&self, Host: &Host, Request: &Invocation) -> Outcome {
        Host.Line(&format!("{} item(s) selected", Request.Selection.len()));
        Outcome::Completed
    }
}

static Instance: Hello = Hello;
ExportModule!(Instance);
```

See the five modules in `Modules/` for complete examples, and [Compatibility.md](Compatibility.md) for the manifest format and ABI stability rules. Flux loads a module only after you approve it, and asks again if the DLL changes.

## Project layout

```
Core/      the Flux executable
  Source/Platform      Win32 wrappers: windows, shell, clipboard, drag and drop, imaging, integration
  Source/FileSystem    enumeration, sorting, search, watching, file operations
  Source/Services      settings, workers, crash reporting, modules, performance
  Source/Interface     drawing: chrome, file views, overlays, menus, themes
  Source/Control       input, commands, panes, sessions, undo
Sdk/       the module SDK (FluxSdk crate)
Modules/   bundled modules
ThirdParty/7zip/   pinned archive library, licenses and corresponding source
```

## Rules

Flux has a short set of non-negotiable rules. Read them before contributing:

- [Rules.md](Rules.md): the core rules. Never break the user, never lose data, never freeze the UI, never get slower.
- [Compatibility.md](Compatibility.md): every contract users and modules depend on.
- [CodeQuality.md](CodeQuality.md): structure, naming and correctness rules.
- [Performance.md](Performance.md): benchmarks, baselines and budgets.

## Configuration and data

| | Location |
|---|---|
| Settings, session, shortcuts, themes, module trust, menu usage | `%APPDATA%\Flux\` |
| Installed modules, crash reports, indexes, folder size cache, backups | `%LOCALAPPDATA%\Flux\` |
| Portable mode | `Data\` next to `Flux.exe` when a `Flux.portable` file exists |

## Special thanks

- [DarkBullNull](https://github.com/DarkBullNull), for safer folder conflict handling and for fixing context menus, folder thumbnails and the file list.
