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
