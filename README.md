# VibeSync

Two folders kept the same, both ways or one way, with a preview of every change before anything
happens.

Pick a left and a right folder (on this PC, a USB stick or a network share) and press Compare.
VibeSync shows every change a sync would make, with arrows, and you can change any of them before
you press Sync. **Two-way** sends changes on either side to the other, **Mirror** makes the right
folder a copy of the left, and **Update** copies new and changed files from left to right and
removes nothing. Nothing is deleted by surprise: a file a sync replaces or removes is kept as an
old version, a sync that would remove or replace a large part of a folder asks once more, and a
file changed on both sides is never settled for you. It is written in Rust with a native Slint
interface, with no browser engine inside: one small exe.

## What it keeps on your PC

- Your folder pairs in `%APPDATA%\com.tedkj.vibesync`, and what each pair looked like after its
  last sync in `%LOCALAPPDATA%\com.tedkj.vibesync` (that is how two-way tells a deleted file from a
  new one).
- Old versions of the files a sync replaced or removed, in a `.vibesync` folder inside each synced
  folder.
- The installer adds a Start menu shortcut and an entry in Installed apps. Uninstalling removes the
  app and leaves your pairs and old versions where they are.

## What it connects to

Nothing on its own. The folders you sync may be on a network share, and when you press About's
"Check this install" it fetches VibeSync's signed release list from getvibeware.com to compare your
install with it.

## From a script or an AI agent

`VibeSync-cli.exe`, installed beside `VibeSync.exe` (by default in
`%LOCALAPPDATA%\Programs\VibeSync`), is VibeSync for scripts and AI agents: a console program that
answers with one JSON document on stdout (exit code 0 done, 1 not done, 2 wrong command line), so
`$x = & VibeSync-cli.exe pairs` in PowerShell waits for it and captures the answer.
`VibeSync-cli.exe help` describes every command, option, field and error code, so an agent that
has never seen VibeSync can use it from that alone. Every answer says whether the command line ran
`elevated` (it never elevates itself, and needs no admin rights for anything). `--out <file.json>`
also writes the document to a file, on every outcome but a wrong command line; it is refused
before any work when its name does not end in `.json`, when its folder does not exist, when it
would land in VibeSync's own data folders, elevated also in Windows, Program Files or a Startup
folder, or when a file is already there (unless `--overwrite`). A refusal carries a word in
`error.state`, never advice.

It never syncs (for now). It copies, replaces, moves and removes nothing in either folder of a
pair, and writes nothing of the window's: your pairs, their last-sync states, results and locks,
and the markers and old versions inside your folders stay as they are. Syncing, the safety stop's
"sync anyway", adding and changing pairs, and the header's mode and compare method stay in the
window.

| Command | What it does |
|---|---|
| `help` | Every command, option, default, example and result field |
| `version` | The app, its version, the contract version (2) and `elevated` |
| `pairs [--limit 100]` | Your saved pairs: both folders exactly as saved, mode, compare method, what is left out, how long old versions are kept, the last sync's result, and whether a sync of it is under way right now; neither folder is opened |
| `plan <pair> [--mode two-way\|mirror\|update] [--compare time\|content] [--conflicts skip\|keep-left\|keep-right\|keep-both] [--set <path>=<action>]... [--all] [--limit 1000] [--max 110s]` | The preview: what a Sync in the window would do now, row by row, with its conflicts, totals, each side's disk and free space, and the safety stop's verdict; nothing is changed |
| `versions <pair> [--find <text>] [--limit 200] [--max 110s]` | The old versions this pair's syncs kept aside in each folder's `.vibesync\versions`, with when, how many files and how big; `--find` lists the files whose path holds a text |

A pair is picked by its name or id; its two folders always come from what you saved in the
window, never from an argument. One you saved on a network share is read there, because you saved
it (Windows finds that server by its name as for any program, so a one-label name may go out by
LLMNR or mDNS to the whole local network, or as a NetBIOS query). Links are never followed: inside
your folders a link is a row left alone, as the window shows it, and a folder whose saved path
goes through a link is not read at all. A file kept only in the cloud is never opened, so
`--compare content` downloads nothing. `--mode` previews another mode without saving it, and such
a plan is never `ready`. The safety stop (more than 500 files, or a quarter of a side, removed or
replaced, or a side emptied) is judged on the plan as first proposed, before `--set` and
`--conflicts`, and its yes stays with you in the window. A folder that is not there, or empty
although the last sync left files in it while the plan would remove files on the other side (an
unplugged drive whose letter now leads to another stick), is an error with no rows, never read as
everything having been deleted there; an empty folder the plan only copies into (a new stick, an
empty mirror target) is planned as the window plans it. While it reads, it holds nothing that
keeps you from renaming or moving folders in your pair (a content compare reads each file in
parts, closing it in between). Rows that
remove a file, or replace a newer one with an older one, come first and are never cut silently.
File names are given exactly (a name that is not valid Unicode is marked `lossy`) and never appear
in `summary`.

A real run against a test pair (its paths shortened), trimmed where it says `...`:

```text
> VibeSync-cli.exe plan Work
{
  "app": "vibesync",
  "version": "0.1.0-preview",
  "contract": 2,
  "elevated": false,
  "command": "plan",
  "ok": true,
  "result": {
    "summary": "Work (two-way, by time): 1 to copy right (1 B), 1 to copy left (19 B), 1 of them replacing a file, 1 to remove on the right, 1 conflict left as it is. A Sync in the window would start without asking.",
    "pair": {
      "id": "a00000000002",
      "name": "Work"
    },
    "mode": "two-way",
    ...
    "sides": {
      "left": {
        "path": "C:\\Sync\\Work\\Left",
        "volume_serial": 2254653256,
        "volume_label": "",
        "file_system": "NTFS",
        "free_bytes": 222560432128,
        "marker": "ours",
        "files": 4,
        "bytes": 15
      },
      ...
    },
    ...
    "hold": null,
    "hold_chosen": null,
    "ready": true,
    "not_ready": [],
    ...
    "items": [
      {
        "path": "gone.txt",
        "folder": false,
        "action": "remove_right",
        "proposed": "remove_right",
        "chosen": false,
        "why": "deleted_left",
        "conflict": false,
        "destructive": true,
        "left": null,
        "right": {
          "kind": "file",
          "size": 1,
          "modified": "2026-11-23T14:12:40+01:00"
        },
        "left_alone": null,
        "note": null
      },
      ...
      {
        "path": "Finance\\budget.xlsx",
        "folder": false,
        "action": "skip",
        "proposed": "skip",
        "chosen": false,
        "why": "both_changed",
        "conflict": true,
        ...
      }
    ],
    "items_total": 4,
    "more": false,
    "destructive_total": 1,
    "destructive_cut": 0
  }
}
```

It never opens a window or a dialog, never asks for administrator rights, never changes the
window's settings or files, never takes the lock that keeps a second sync off a pair, never starts
a program and never checks for updates. `VibeSync.exe` itself is unchanged.

## Download

Get the installer from [Releases](https://github.com/tedkj/vibesync/releases) or from
[getvibeware.com](https://getvibeware.com). It installs for your user only, without admin rights.
The installer, VibeSync.exe and its uninstaller are code signed by "Open Source Developer Ted
Kenneth Johansen" (right-click the file, Properties, Digital Signatures). The certificate is new, so
Windows SmartScreen may still warn before it runs. Compare the installer's SHA-256 with the one in
`SHA256SUMS.txt` on the release page:

```powershell
Get-FileHash .\VibeSync_0.1.0-preview_x64-setup.exe
```

## Building from source

You need a current stable Rust toolchain on Windows (the MSVC target).

```sh
cargo build --release --locked
```

The app is then at `target\release\vibesync.exe`. `vendor/` holds Slint's `i-slint-core` 1.18.1
with one small repaint fix; `vendor/README.md` says what changed and why.

### Building the installer

`installer\build.ps1` builds the app and its installer,
`target\release\bundle\VibeSync_<version>_x64-setup.exe`. It needs the official NSIS 3.13:
download `nsis-3.13.zip` from SourceForge (SHA-256
`ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8`) and unpack it to
`_tools\nsis-3.13` in the folder that holds this repository. The script checks that whole folder
against a pinned hash before it runs anything from it. `installer\notices.ps1` writes
`THIRD-PARTY-NOTICES.txt` for each build (every crate the app links, with its licence text), and
the installer puts it and `LICENSE` next to the app.

## License

[AGPL-3.0](LICENSE). Use it, change it, share it. If you hand out a changed version, or run one as
a service for other people, you share your changes under the same license. Slint is used under
its GPLv3 option.

Made in Norway by Ted K. Johansen.
