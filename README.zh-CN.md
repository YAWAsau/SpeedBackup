# SpeedBackup

[繁體中文](README.md) · [简体中文](README.zh-CN.md) · [English](README.en.md)

Android 应用与数据备份工具，提供原生 App 界面、本地备份及 SMB／WebDAV 远程备份。

<p align="center">
 <a href="https://deepwiki.com/YAWAsau/SpeedBackup"><img src="https://deepwiki.com/badge.svg" alt="Ask DeepWiki" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/stargazers"><img src="https://img.shields.io/github/stars/YAWAsau/SpeedBackup?label=stars&style=flat-square" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/releases"><img src="https://img.shields.io/github/downloads/YAWAsau/SpeedBackup/total?style=flat-square" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/releases/latest"><img src="https://img.shields.io/github/v/release/YAWAsau/SpeedBackup?label=release&style=flat-square" /></a>
 <a href="https://choosealicense.com/licenses/gpl-3.0"><img src="https://img.shields.io/github/license/YAWAsau/SpeedBackup?label=License&style=flat-square" /></a>
 <a href="https://t.me/yawasau_script"><img src="https://img.shields.io/badge/Follow-Telegram-blue.svg?logo=telegram&style=flat-square" /></a>
</p>

<p align="center">
  <a href="https://github.com/YAWAsau/SpeedBackup/releases/latest">下载最新版</a> ·
  <a href="docs/USER_GUIDE.md">使用指南</a> ·
  <a href="docs/FAQ.md">常见问题</a> ·
  <a href="RELEASE_NOTES.md">本次更新</a> · <a href="CHANGELOG.md">完整更新日志</a>
</p>

## 特色

- **独立 APK 运行与自动更新**：内嵌 Rust 后端与 Android Dex，从桌面图标启动。内置 GitHub Release 新版检测、签名验证与 Root 静默升级。
- **应用、系统与媒体备份**：批量备份／恢复 APK、Split APK、应用数据、OBB、通话记录、短信、Wi-Fi 设置与自定义文件夹，并支持完整本机与远程备份管理。
- **应用状态与安全守护**：支持 SSAID、权限、AppOps 与电池策略备份还原；采用 Rust 守护进程 独占 UID 冻结守护与 `SettingsProvider` 安装验证策略。
- **本机与远程**　支持 SMB／WebDAV、局域网设备探索、流式传输备份与还原，以及附带运行条件的定时备份。
- **跳过未变更项目**：依版本、大小与状态记录判断是否需要重新备份；异常中断遗留的临时归档文件支持后台自动清理。
- **三种语言、两套界面**　可切换繁体中文、简体中文及英文，选用 Material 3 或 Miuix，支持深浅色与自定义壁纸。
- **悬浮窗与跨版本接回**：提供系统悬浮窗实时进度和预计剩余时间；切到后台或跨版本重开皆可安全接回进行中的工作，并自动封存异常诊断包。

目前版本：**v1683**。本次添加与修复见 [发行说明](RELEASE_NOTES.md) 或 [GitHub Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest)。

## 开始使用

**需求：Android 9 以上、arm64 设备及 Root 权限（Magisk／KernelSU／KernelSU Next／APatch）。**

1. 从 [Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest) 下载并安装 `SpeedBackup-v*.apk`。
2. 打开 SpeedBackup，依引导授予 Root 权限后即自动进入主界面。
3. 在「设置 → 备份设置」选择备份位置与项目，保存后到「功能」页开始备份或恢复。

> **旧版脚本用户迁移**：直接下载安装新版独立 APK 即可使用，先保留原备份，确认新版能读取既有目录后再开始还原，无须通过旧版脚本运行在线更新。

GitHub 自动产生的 **Source code** 压缩档为源代码，并非可安装的手机运行包。完整操作说明见 [使用指南](docs/USER_GUIDE.md)。

## 远程登录与还原

- SMB 填入账号后，若服务器将连接降级为访客或匿名，验证就会失败。要使用允许匿名的共享，请把账号和密码都留空。
- WebDAV 具名登录需要服务器发出 Basic 或 Digest 验证挑战。公开目录若免登录即可列出，程序无法确认密码是否正确。
- 更改账号、密码或地址后，请先重新验证设备，再运行远程作业。启用定时任务前建议先手动测试。本机备份不受影响。
- 还原会覆盖选取的数据，请先保留副本。安装由 Rust 调用 Android 软件包管理器，仍保留 Binder 验证与中断复原。签名不相符且无法证明换钥承接时，会阻挡应用状态还原。

## 文档

| 想了解的内容 | 文档 |
|---|---|
| 备份、恢复、远程连接、外观与更新 | [使用指南](docs/USER_GUIDE.md) |
| 高级设置字段 | [配置文件参考](docs/CONFIGURATION.md) |
| 常见问题、日志与核验范围 | [问题排查](docs/FAQ.md) |
| 后端分工、数据格式与兼容性 | [架构说明](docs/ARCHITECTURE.md) |
| 从源代码编译 | [构建指南](BUILDING.md) · [来源范围](docs/UPSTREAM_SOURCES.md) |

## 源代码与构建

本项目已附带 APK／Dex／Rust 所需的上游来源与依赖。依 [构建指南](BUILDING.md) 备妥工具后，直接运行 `./build.ps1`，即可依序构建 Dex、Rust 与 APK；Fork 可产生自己的签名，无须另外还原上游包。

busybox、zstd、SMB、tar 的源代码及构建目录不包含在此包，`tools/` 必要可执行文件仍保留。详见 [来源范围](docs/UPSTREAM_SOURCES.md)。

修改版 Samba 的对应源代码、补丁与重建说明另附于 [v1683 发行页](https://github.com/YAWAsau/SpeedBackup/releases/tag/v1683) 的 `Samba-SpeedBackup-v1683.zip`。

## 问题回报

请附上版本、重现步骤、截屏及 App 导出的 `speed_debug` 调试包。

- [GitHub Issues](https://github.com/YAWAsau/SpeedBackup/issues)
- [Telegram 频道](https://t.me/yawasau_script)
- QQ 群：`976613477`
- 酷安：[@落叶凄凉TEL](http://www.coolapk.com/u/2277637)

## 鸣谢

感谢所有提供代码、想法、测试与文档协助的贡献者。

<details>
<summary>查看贡献者与贡献内容</summary>

App 内可从「关于 → 鸣谢」查看头像与贡献说明；说明跟随界面语言，名称保留原样。

| 贡献者 | 贡献内容 |
|--------|----------|
| [kmou424](https://github.com/kmou424)(臭批老k) | 提供部分验证函数思路 |
| skkk-10p | 提供早期 native static 支持 |
| 雨季少年 | 提供早期 Samba 构建与服务器支持，远程备份思路发起者 |
| h1jacker | 提供自动发现 WebDAV 方案，以及早期各种构建支持 |
| [雄氏老方](http://www.coolapk.com/u/665894)(屑老方) | 提供自动更新脚本方案 |
| [sakuradairong](https://github.com/sakuradairong)(雨季騷年/胖子老陳) | 添加 WebDAV / SMB 功能与测试 |
| [XayahSuSuSu](https://github.com/XayahSuSuSu) | 数据备份 App 作者，提供 SELinux context 与脚本早期 Dex 支持 |

`文檔編輯：Petit-Abba, YuKongA`

</details>

第三方组件及授权见 [开源授权说明](docs/OPEN_SOURCE_LICENSES.md)。

## 支持与授权

如果 SpeedBackup 对你有帮助，欢迎 [赞助支持](https://paypal.me/YAWAsau?country.x=TW&locale.x=zh_TW)。

本项目采用 [GNU GPL v3.0](LICENSE)，第三方组件依各自授权条款提供。

## 保留文件与手动清理

遇到同名文件时，请先检查 `.speedbackup-conflict-*` 的内容。系统刻意保留这些文件，不会自动删除。等所有备份、还原与交接结束，确认新文件完整且旧文件已另存后，才可手动移除不再需要的副本。

下载后若诊断出现 `STAGE_RETAINED`，请核对日志中的路径。旧版 `.sb_download_retired-*` 可能因权限、拥有者或目录深度而保留。确认没有工作使用该目录且不再需要内容后，才可手动清除该目录。不要修改整个备份目录的权限。`STAGE_DEFERRED` 表示已到本次清理上限，下次再继续。

## 还原与守护

- 成功还原 SSAID 后，请尽快重启设备，让系统重新加载设置。守护只追踪本次开机期间成功还原且身份符合的应用。守护写回前会重新检查文件，仍无法与系统的写入完全互斥。
- 旧内核还原使用中的输入法时，若无法确认进程已停止，会停止该应用的还原。可先切换其他输入法再重试。
- 还原前检查套件与进程身份。若进程重新启动，会重新核对守护状态，无法确认安全写入时停止该项。系统应用、共用 UID、桌面与输入法另有保护。
- 亮屏伪装期间会监看支持音量键的输入设备，包括外接键盘。旧内核若不支持事件过滤，程序会丢弃其他按键事件，不记录按键内容。

## 未冻结模式的一致性提醒

目录指纹仅供警告，不能作为完整性证明。

目录指纹比对文件名、目录结构与文件元数据，不读取整份内容。若同大小覆盖发生在同一个文件系统时间刻度，时间戳可能没有变化，外接存储设备尤其常见。需要完整一致性时请先关闭应用。外部数据的 `Backup_*` 排除规则与 tar 相同，作用于所有深度。未冻结打包不因服务换代而重传。还原清除前仍会确认原始服务，清除后仅在没有冻结租约且检查通过时接受接手的服务，不会再次送出清除请求。
