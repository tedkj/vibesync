# VibeSync

Two folders kept the same, both ways or one way, with a preview of every change before anything
happens.

Pick a left and a right folder (on this PC, a USB stick or a network share) and press Compare.
VibeSync shows every change a sync would make, with arrows, and you can change any of them before
you press Sync. **Two-way** sends changes on either side to the other, **Mirror** makes the right
folder a copy of the left, and **Update** copies new and newer files from left to right and
removes nothing. Nothing is deleted by surprise: a file a sync replaces or removes is kept as an
old version, a sync that would remove or replace a large part of a folder asks once more, and in
Two-way a file changed on both sides is never settled for you. It is written in Rust with a native Slint
interface, with no browser engine inside: one small exe.

A pair cannot be saved with a folder where a sync would reach Windows' files or VibeSync's own:
the root of the drive Windows is on (`C:\`), your user folder or any folder above it (such as
`C:\Users`), Windows, Program Files, or VibeSync's own data folders (a folder that holds them or is
inside them too). A folder inside your user folder, such as Documents, is fine, and so is the root
of any other drive. The check follows links and subst drives to the real folder. A pair saved
before this rule still opens and syncs, and shows a warning in its settings and when it is
compared.

Compare by "Size and time" counts two files as the same when they have the same size and their
modified times are at most 2 seconds apart (FAT, exFAT and many NAS keep times in 2-second steps).
A two-way pair also compares each side with how it was after the last sync, so an edit made since
then is seen. Mirror and Update do not: there a same-size edit made within 2 seconds of the other
side's time looks the same, and only Compare by "Content" catches it.

## What it keeps on your PC

- Your folder pairs in `%APPDATA%\com.tedkj.vibesync`, and what each pair looked like after its
  last sync in `%LOCALAPPDATA%\com.tedkj.vibesync` (that is how two-way tells a deleted file from a
  new one).
- Old versions of the files a sync replaced or removed, in a `.vibesync` folder inside each synced
  folder.
- Run from a USB stick (or with a file named `portable` next to the exe) it keeps them in
  `VibeSync-data` beside the exe instead, and writes nothing to the PC's profile or registry
  besides the files you sync. A copy on the drive that holds Windows or your AppData folder is
  never taken for a stick, whatever kind of disk it is; only a file named `portable` makes it
  portable. Windows itself still records that a program ran (Prefetch,
  recent-programs lists) and the folders you pick. Folders on the copy's own drive travel with the
  copy, whatever letter the drive gets: they are saved without the letter, on a stick or any other
  drive the copy runs from; folders on other drives are saved as typed. A one-way pair (Mirror or Update) made on another PC says so before
  you sync it, since a folder such as `C:\Users\...` is another folder on this PC; once synced here,
  it is this PC's. VibeSync's own data folder can't be a side, so neither can the stick's root or
  the folder that holds the exe. On a stick that can't be written, the saved settings and pairs are
  read, changes last until VibeSync closes, and pairs can be compared but not synced.
- The installer adds a Start menu shortcut and an entry in Installed apps. Uninstalling removes
  `VibeSync.exe`, `VibeSync-cli.exe`, the uninstaller, the licence files, the shortcut, the install
  folder (by default `%LOCALAPPDATA%\Programs\VibeSync`) when nothing else is left in it, and the
  Installed apps entry (`HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\VibeSync`). It
  leaves your pairs in `%APPDATA%\com.tedkj.vibesync`, the last-sync state and the command line's
  plans and runs in `%LOCALAPPDATA%\com.tedkj.vibesync`, and each folder's `.vibesync` with its old
  versions. A `VibeSync-data` folder beside the exe stays too, and the uninstaller says where it
  is. Delete those yourself to remove everything.

## What it connects to

Nothing on its own. The folders you sync may be on a network share, and when you press About's
"Check this install" it fetches VibeSync's signed release list from getvibeware.com to compare your
install with it.

The check of the files' signatures stays offline, so it does not ask whether the signing
certificate was revoked. It compares each file with the signed release list instead. An old copy
of that list can hide that a newer version exists. It cannot make a changed file pass.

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

It syncs only one way: `plan` shows what a sync would do and, when it is ready, saves it under a
`plan_id`; `apply <plan_id>` carries it out once, by the window's own sync. Before it changes
anything, `apply` plans again and goes on only when the new plan is the saved one row for row
(every file's path, action, reason, size, modified time and file id on both sides); otherwise it
answers `changed` with the rows that differ and changes nothing. Each row is checked once more
right before its step. The result is exactly what the window's Sync would have left: the same
files, the same last-sync state and markers, the same old versions, so the window carries on from
a sync made here and the reverse. Every file a sync replaces or removes goes to that folder's
`.vibesync\versions` first; that is the only undo there is (`versions` lists them; bring a file
back with Explorer). Whatever you can do in the window, an agent can ask for the same way: `plan
--sync-anyway` is the window's "Sync anyway", `edit-pair --mode` its mode menu, `add-pair`,
`edit-pair` and `remove-pair` its pair dialog, a folder on your NAS (a share or a mapped drive you
saved in a pair) syncs here as it does there, and a folder that is not the one this pair last
synced (another drive, an older copy, a restore) is synced as the window syncs it: a two-way pair
as a first sync, which removes nothing; a mirror as planned, removals on the right included, and
the plan's note `marker_missing_one_way` says how many. A two-way side that holds no file VibeSync
would sync although the pair synced before (emptied together with its VibeSync folder) is asked
about in the window before everything is copied back into it; here its plan is not ready
(`side_emptied`) until you pass `--sync-anyway`, the window's answer.

| Command | What it does |
|---|---|
| `help` | Every command, option, default, example and result field |
| `version` | The app, its version, the contract version (2) and `elevated` |
| `pairs [--limit 100]` | Your saved pairs: both folders exactly as saved, mode, compare method, what is left out, how long old versions are kept, the last sync's result, and whether a sync of it is under way right now (a lock file a power cut left behind reads as one until the window compares or syncs that pair once); neither folder is opened |
| `add-pair <left> <right> [--name] [--mode] [--compare] [--exclude <pattern>]... [--include <pattern>]... [--developer] [--keep-days 7\|30\|90\|0] [--compare-on-open on\|off]` | A new pair, as the window's New pair dialog saves it, with the dialog's own checks (the folders there, not one inside the other, none of the folders a pair cannot use (above), no other pair of that name or those folders) |
| `edit-pair <pair> [--name] [--left] [--right] [--mode] [--compare] [--exclude ...] [--include ...] [--developer] [--keep-days] [--compare-on-open]` | Changes what is given, as the pair settings and the header's menus do; other folders make the next sync a first sync |
| `remove-pair <pair>` | Removes the pair, as the window's Remove does: both folders and their old versions stay exactly as they are |
| `plan <pair> [--mode two-way\|mirror\|update] [--compare time\|content] [--conflicts skip\|keep-left\|keep-right\|keep-both] [--set <path>=<action>]... [--sync-anyway] [--entries 2000000] [--all] [--limit 1000] [--max 110s]` | The preview: what a sync would do now, row by row, with its conflicts, totals, each side's disk and free space, and the safety stop's verdict; nothing in either folder is changed; a ready plan gets a `plan_id` (kept 30 days) |
| `apply <plan_id> [--max 110s] [--limit 200]` | The plan, once, by the window's own sync, after it is planned again and found the same row for row: what was copied, removed (kept as old versions) and moved, every row that was not done and why, and where the old versions went |
| `start plan <pair> [...] [--max 24h]`, `start apply <plan_id> [--max 24h]`, `status <run>`, `stop <run>`, `runs` | The same in the background for a big pair or a long content compare: `status` gives the entries listed or the counts and the file being worked on, and a finished plan's `plan_id` and rows; `stop` stops a sync between two files as the window's Cancel does |
| `history [--pair <pair>] [--limit 20]` | The applies of the last 30 days: when, how they went, what they changed; one whose process was killed is settled here by what the pair's state and markers say now |
| `versions <pair> [--find <text>] [--limit 200] [--max 110s]` | The old versions this pair's syncs kept aside in each folder's `.vibesync\versions`, with when, how many files and how big; `--find` lists the files whose path holds a text |

A pair is picked by its name or id; its two folders always come from what you saved (in the
window or with `add-pair`/`edit-pair`), never from a plan or record file. `plan`, `apply` and
`versions` open one you saved on a network share or a mapped drive there, because you saved it
(Windows finds that server by its name as for any program, so a one-label name may go out by LLMNR
or mDNS to the whole local network, or as a NetBIOS query); `add-pair` and `edit-pair` take a share
on a server one of your pairs already names or one you mapped a drive letter to. A share's server
resolves the path itself, so a link the server follows without saying so (a Samba share with
"wide links") is not seen, by the window either. Links are never followed: inside your folders a link is a row
left alone, as the window shows it, never written through or removed as a folder, and a folder
whose saved path goes through a link is not read at all. While `apply` syncs, each folder of the
pair is held from its drive down (on a share: every folder from the share down, proved the same
folder by its file id where the server gives one), so it cannot be renamed or swapped for a link meanwhile; it
takes the window's own per-pair lock for the length of the sync, so the window and the command
line never sync one pair at once. A sync killed halfway needs no repair: the next `plan` shows
what is left (a two-way pair's next sync is then a first sync, which removes nothing) and the next
`apply` or the window finishes it. A file kept only in the cloud is never opened, so
`--compare content` downloads nothing, and a content plan is applied without reading the files
again (its verdicts hold only while every file's size, time and id are the plan's). `--mode`
previews another mode without saving it, and such a plan is never `ready` (`edit-pair --mode`
saves one). The safety stop (more than 500 files, or a quarter of a side that holds 20 files or
more, removed or replaced, or a side emptied) is judged on the plan as first proposed, before
`--set` and `--conflicts`; a plan it holds gets no `plan_id` unless you pass `--sync-anyway` (the
window's "Sync anyway": look at the preview first, is it the right drive?), and then `apply`
refuses if the plan made again holds at more than the numbers you passed. `--entries` raises the
2 000 000-entry bound a plan stops at (up to 20 000 000). A folder that is not there is an error
with no rows (`side_missing`), always. A
folder that is empty although the last sync left files in it while the plan would remove files on
the other side (an unplugged drive whose letter now leads to another stick) is an error with no
rows too (`side_empty`), never read as everything having been deleted there, unless you pass
`--sync-anyway`: then it is planned as the window's "Sync anyway" plans it, the plan's note says
that side is empty, and the files it removes from the other side go to old versions; an empty
folder the plan only copies into (a new stick, an empty mirror target) is planned as the window
plans it. While it reads, it holds nothing that
keeps you from renaming or moving folders in your pair (a content compare reads each file in
parts, closing it in between). Rows that
remove a file, or replace a newer one with an older one, come first and are never cut silently.
File names are given exactly (a name that is not valid Unicode is marked `lossy`) and never appear
in `summary`.

A plan and its apply against a test pair (paths shortened, ids and numbers as such runs give
them), trimmed where it says `...`:

```text
> VibeSync-cli.exe plan Work
{
  "app": "vibesync",
  "version": "0.8.0",
  "contract": 2,
  "elevated": false,
  "command": "plan",
  "ok": true,
  "result": {
    "summary": "Work (two-way, by time): 1 to copy right (1 B), 1 to copy left (19 B), 1 of them replacing a file, 1 to remove on the right, 1 conflict left as it is. Ready: apply takes its plan_id and carries it out.",
    "plan_id": "001795600862957-06636",
    "expires": "2026-12-25T11:01:02+01:00",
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

> VibeSync-cli.exe apply 001795600862957-06636
{
  ...
  "command": "apply",
  "ok": true,
  "result": {
    "summary": "Work (two-way): 1 copied right, 1 copied left, 1 removed, 0 moved. Every file it replaced or removed was kept as an old version first.",
    "plan": "001795600862957-06636",
    ...
    "outcome": "ok",
    "counts": { "copied_right": 1, "copied_left": 1, "removed_left": 0, "removed_right": 1, "moved": 0, "folders_made": 0, "folders_removed": 0, "bytes": 20 },
    "rows": { "done": 3, "failed": 0, "changed": 0, "left_alone": 0, "not_reached": 0 },
    "items": [],
    ...
    "versions": [ { "side": "right", "folder": "C:\\Sync\\Work\\Right\\.vibesync\\versions\\2026-11-25_110103" } ],
    "state_saved": true,
    "stopped": null,
    ...
  }
}
```

It never opens a window or a dialog, never asks for administrator rights, never changes the
window's settings (your list of pairs only with `add-pair`, `edit-pair` and `remove-pair`, and
with `apply`, which only marks a one-way pair made on another PC as this PC's; each landed on the
list as it is on disk, as the window's own save does). A VibeSync window that is open keeps
its own copy of each pair: the next time you change a pair there, it writes its whole copy of that
pair back, undoing a change made here or bringing back a pair removed here, so close or reopen the
window first. It takes the window's per-pair lock while `apply` syncs or `edit-pair` saves a
change that affects syncing. It never
starts a program other than its own background copy (`start plan`, `start apply`) and never checks
for updates. `VibeSync.exe` itself is unchanged.

A background run (`start plan`, `start apply`) leaves the terminal's job when the job allows it,
so it keeps running after the terminal closes. `stop <run>` ends it. With
`--out <file> --overwrite`, the old file is gone once the run starts.

The command line's shared plumbing (`cli_guard`, `cli_core` and `cli_runs`) is the
[`vibeware-cli`](https://github.com/tedkj/vibeware-cli) library, the same for every VibeWare app. Not every app uses every part of it.

## Download

Get the installer from [Releases](https://github.com/tedkj/vibesync/releases) or from
[getvibeware.com](https://getvibeware.com). It installs for your user only, without admin rights.
The installer, VibeSync.exe, VibeSync-cli.exe and the uninstaller are code signed by "Open Source
Developer Ted Kenneth Johansen" (right-click the file, Properties, Digital Signatures). Compare the installer's SHA-256 with the one in
`SHA256SUMS.txt` on the release page:

```powershell
Get-FileHash .\VibeSync_0.8.0_x64-setup.exe
```

Builds are not reproducible yet. The hash and the signature show that your download is the
published file. They do not show that it was built from this source.

There is a portable copy too, `VibeSync_<version>_x64-portable.zip`, on the same release page: the
same two signed exes with a file named `portable` beside them, and no installer. Unzip it to a folder of your own
and start `VibeSync.exe`; it keeps what it saves in `VibeSync-data` next to the exe. Its SHA-256 is in
`SHA256SUMS.txt` as well.

## Building from source

You need Rust on Windows (the MSVC target). `rust-toolchain.toml` pins Rust 1.99.1, and rustup
picks it up by itself.

```sh
cargo build --release --locked
```

The app is then at `target\release\vibesync.exe`. Slint is used as published
(`vendor/README.md` says why the patched copy it once carried is gone).

The test suites are kept out of this repository. Comments in the code that name a file under
`tests/` refer to them. Mentions of SPEC or DECISIONS in comments
point to the author's own notes, which are not published.

`cargo audit` reports 0 vulnerabilities, and a handful of "unmaintained" notices for crates that
the UI toolkit (Slint) pulls in. Those have no fixed version upstream yet.
One advisory is set aside in `.cargo/audit.toml`: RUSTSEC-2026-0724 in `zbus`, a crate for
Linux desktops that is not part of the Windows app.

### Building the installer

`installer\build.ps1` builds the app and its installer,
`target\release\bundle\VibeSync_<version>_x64-setup.exe`, and the portable zip beside it. It needs the official NSIS 3.13:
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
