# SpeedBackup

[繁體中文](README.md) · [简体中文](README.zh-CN.md) · [English](README.en.md)

Back up Android apps and data locally or stream them to SMB and WebDAV servers.

<p align="center">
 <a href="https://deepwiki.com/YAWAsau/SpeedBackup"><img src="https://deepwiki.com/badge.svg" alt="Ask DeepWiki" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/stargazers"><img src="https://img.shields.io/github/stars/YAWAsau/SpeedBackup?label=stars&style=flat-square" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/releases"><img src="https://img.shields.io/github/downloads/YAWAsau/SpeedBackup/total?style=flat-square" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/releases/latest"><img src="https://img.shields.io/github/v/release/YAWAsau/SpeedBackup?label=release&style=flat-square" /></a>
 <a href="https://choosealicense.com/licenses/gpl-3.0"><img src="https://img.shields.io/github/license/YAWAsau/SpeedBackup?label=License&style=flat-square" /></a>
 <a href="https://t.me/yawasau_script"><img src="https://img.shields.io/badge/Follow-Telegram-blue.svg?logo=telegram&style=flat-square" /></a>
</p>

[Download v1683](https://github.com/YAWAsau/SpeedBackup/releases/tag/v1683) · [Release notes](RELEASE_NOTES.md) · [Changelog](CHANGELOG.md)

## Getting started

You need Android 9 or later, an ARM64 device and root access through Magisk, KernelSU, KernelSU Next or APatch.

1. Install `SpeedBackup-v1683.apk` from [Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest). The source archives are for developers. Users of the legacy script can install the standalone APK directly.
2. Open the app and grant root access. Choose a destination and select what to back up in Settings.
3. Start a backup from Features. Check the log and verify your backup before restoring. Restore overwrites selected data, so keep an independent copy.

## What you can back up

- Apps, split APKs, app data, OBB files, custom folders, call history, messages and Wi-Fi settings.
- App state including permissions, AppOps, SSAID and battery policies, subject to device support and identity checks.
- Schedule jobs with conditions, skip unchanged items and monitor progress in the background. Reopen the app to reconnect to an active task.
- Choose English, Traditional Chinese or Simplified Chinese and Material 3 or Miuix. The built-in updater checks release signatures.

## Remote access

For SMB, a named login fails if the server grants only guest or anonymous access. Leave **both** fields blank for a share that explicitly allows anonymous access. WebDAV needs a Basic or Digest challenge to check a named login. A public directory listing cannot confirm a password.

Verify the device again after editing the address, account or password. Remote actions remain blocked until verification succeeds. Test manually before relying on a schedule. Local backups are unaffected.

## Restore and cleanup

- Rust calls the Android package manager and retains Binder verification and interruption recovery. App state restoration requires matching signing identities when recorded, including verified key rotation. Shared UIDs can limit which settings are safe to apply.
- After restoring SSAID, reboot when convenient so Android reloads it. The guard covers verified restores during the current boot and cannot exclude all concurrent system writes.
- On older kernels, switch keyboards before retrying a restore if the active keyboard cannot be stopped safely. A process restart triggers guard checks. An unconfirmed guard can stop an item.
- Simulated screen-off monitors volume keys, including external keyboards. Other key events are discarded on older kernels without filter support. Key contents are not logged.
- Without freezing, directory fingerprints compare paths and metadata only. Same-size writes within one timestamp interval may go unnoticed. Close apps first for consistency. External data excludes `Backup_*` at every depth. A daemon handoff does not replay a clear request.
- Inspect `.speedbackup-conflict-*` and any `.sb_download_retired-*` path reported with `STAGE_RETAINED`. Remove these only after all jobs and handoffs finish and you have verified the replacement and saved any needed originals. Avoid changing permissions across the backup tree. `STAGE_DEFERRED` indicates cleanup will continue later.

## Documentation and builds

[User guide](docs/USER_GUIDE.md) · [Settings](docs/CONFIGURATION.md) · [FAQ](docs/FAQ.md) · [Architecture](docs/ARCHITECTURE.md) · [Build guide](BUILDING.md) · [Upstream sources](docs/UPSTREAM_SOURCES.md)

Follow the build guide and run `./build.ps1` to build Dex, Rust and the APK. Forks need their own signing identity. External tools are bundled as executables. The [v1683 release](https://github.com/YAWAsau/SpeedBackup/releases/tag/v1683) includes the modified Samba source, patches and build instructions in `Samba-SpeedBackup-v1683.zip`.

## Support and credits

[Issues](https://github.com/YAWAsau/SpeedBackup/issues) · [Telegram](https://t.me/yawasau_script) · QQ 976613477 · [Coolapk](http://www.coolapk.com/u/2277637) · [Donate](https://paypal.me/YAWAsau?country.x=TW&locale.x=zh_TW)

| Contributor | Contribution |
|---|---|
| [kmou424](https://github.com/kmou424)(臭批老k) | Verification design |
| skkk-10p | Early static native builds |
| 雨季少年 | Early Samba builds, server support and remote backup design |
| h1jacker | WebDAV discovery and early builds |
| [雄氏老方](http://www.coolapk.com/u/665894)(屑老方) | Script update design |
| [sakuradairong](https://github.com/sakuradairong)(雨季騷年/胖子老陳) | WebDAV and SMB implementation and testing |
| [XayahSuSuSu](https://github.com/XayahSuSuSu) | SELinux context handling and early Dex support |

Documentation by Petit-Abba and YuKongA. Thanks to everyone who contributed code, testing and ideas.

[GNU GPL v3.0](LICENSE) · [Third-party licenses](docs/OPEN_SOURCE_LICENSES.md)
