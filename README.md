# Save Reaper

Quiet, versioned save backups for your PC games.

> Screenshot: ![Save-Reaper](https://iili.io/w3vriY8j.png)

## What it does

- Backs up each game's save files into timestamped zip versions and skips the backup when nothing changed.
- Restores any version. It saves your current files first, so a restore can be undone.
- **Scan this PC** finds saves for thousands of games using the community Ludusavi manifest.
- **Drag and drop a game.** Drop a game's `.exe`, a shortcut (`.lnk` or `.url`) or its install folder onto the window. Save Reaper finds the game and looks up two kinds of save locations: the normal one for purchased games, and the emulator/pirated one.
- Optional automatic backups every few minutes, hours or days, run by Windows Task Scheduler, so the app can stay closed.
- Optional tray icon. Choose whether the close button asks, keeps it running, or quits.
- Optional Start with windows on/off switch in Settings. When it's on, Windows starts Save Reaper at sign-in.
- Delete any single backup, back up or remove several games at once.
- Fully portable: your games list (`data\`) and backups (`Backups\`) live next to the exe.

## Download

Get the latest zip from [Releases](../../releases), extract it anywhere writable and run `SaveReaper.exe`.
Each release has a `.sha256` file so you can verify the download.

Windows may show a SmartScreen warning because the exe is not code-signed. Choose **More info, Run anyway**, or build it yourself.

## How it works

- Backups are plain `.zip` files in `backups\<game>\`. You can open them with any zip tool.
- A version is skipped when a hash of all file names, sizes and contents matches the latest one.
- Auto backup creates a Task Scheduler task that runs `SaveReaper.exe --silent`. Turn it off in Settings to remove it.
- The app makes no network requests except downloading the Ludusavi manifest when you scan. No telemetry.

## Build from source

1. Install [Rust](https://rustup.rs) and the Visual Studio Build Tools (MSVC and a Windows SDK).
2. `cargo build --release`
3. The app is `target\release\SaveReaper.exe`.

## Limits

- Windows only. Registry-based saves are not backed up.
- Game detection for installed games covers Steam libraries. Other saves are found by their usual folders.
- Always keep an extra copy of saves you care about, and test a restore once before you rely on it.

## License

GPL-3.0. See [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Only the legit games save location data comes from the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest),
which is compiled from [PCGamingWiki](https://www.pcgamingwiki.com) (CC BY-NC-SA 3.0).
Built with [Slint](https://slint.dev).

Not affiliated with any game publisher, store or Ludusavi.
