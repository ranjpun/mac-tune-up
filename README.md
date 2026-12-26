# Mac Tune-up

A careful cleaner, optimizer, disk checker and file recovery app for macOS 12 or later, on Apple silicon and Intel. Written in Rust.

**All rights reserved.** You may not use, change, share or sell this software without written permission. It comes without a warranty. See [LICENSE](LICENSE).

## What it does

- **Storage:** clears caches and old logs on this Mac or an external drive, and shows free space before and after.
- **Memory:** lists idle apps and closes or restarts the ones you pick.
- **Space report and hourly watch:** shows the largest folders, and can notify you when free space suddenly falls.
- **Disks:** checks, repairs, mounts and ejects drives.
- **Recovery:** finds deleted files on external drives, memory cards and raw disk images.
- **Move to a drive:** moves a big folder to an external APFS drive, compares every file, and leaves a link in its place.
- **System tools:** maintenance tasks, hidden settings, background helpers and an uninstaller.

## Safety

- It shows what it will do and asks before deleting.
- It skips files in use, and recovery or autosave files kept inside caches.
- Recovery opens the source drive for reading only, and won't save to that same drive.
- It doesn't erase or format disks.

Keep a backup. This is new software, and recovery and clearing have been tested mainly on test data.

## Install (with permission only)

1. Download `Mac.Tune-up.zip` from [Releases](https://github.com/ranjpun/mac-tune-up/releases/latest), unzip it, then move the app to Applications.
2. The app isn't notarized by Apple, so macOS blocks it the first time. If you trust it, open System Settings > Privacy & Security and click **Open Anyway**.

## Limits

- Recovery can't scan the internal disk. Modern Macs encrypt it and wipe deleted data.
- File names come back only from FAT and exFAT drives. Files stored in pieces may be damaged.

## Privacy

Nothing about your Mac is sent anywhere. Once a day the app asks GitHub for the latest version number. You can turn that off on the Overview screen. It never downloads or installs updates by itself.

## Build

Run `./build.sh` on a Mac with Rust and Xcode's command line tools.

## Licence

All rights reserved; see [LICENSE](LICENSE)

## Licence

All rights reserved; see [LICENSE](LICENSE). The Rust libraries it uses keep their own licences, listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
