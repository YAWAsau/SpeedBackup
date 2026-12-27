# SpeedBackup

[繁體中文](README.md) · [简体中文](docs/i18n/README.zh-CN.md) · [English](docs/i18n/README.en.md) · [Русский](docs/i18n/README.ru.md) · [Bahasa Indonesia](docs/i18n/README.id.md) · [Português (Brasil)](docs/i18n/README.pt-BR.md) · [Español](docs/i18n/README.es.md) · [日本語](docs/i18n/README.ja.md)

Android 應用與資料備份工具，提供原生 App 介面、本地備份及 SMB／WebDAV 遠端備份。

<p align="center">
 <a href="https://deepwiki.com/YAWAsau/SpeedBackup"><img src="docs/ask-deepwiki.svg" alt="Ask DeepWiki" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup"><img src="https://img.shields.io/github/stars/YAWAsau/SpeedBackup?label=stars&style=flat-square" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/releases"><img src="https://img.shields.io/github/downloads/YAWAsau/SpeedBackup/total?style=flat-square" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/releases/latest"><img src="https://img.shields.io/github/v/release/YAWAsau/SpeedBackup?label=release&style=flat-square" /></a>
 <a href="https://choosealicense.com/licenses/gpl-3.0"><img src="https://img.shields.io/github/license/YAWAsau/SpeedBackup?label=License&style=flat-square" /></a>
 <a href="https://t.me/yawasau_script"><img src="https://img.shields.io/badge/Follow-Telegram-blue.svg?logo=telegram&style=flat-square" /></a>
 <a href="https://crowdin.com/project/speedbackup"><img src="https://badges.crowdin.net/speedbackup/localized.svg" alt="Crowdin" /></a>
</p>

<p align="center">
  <a href="https://github.com/YAWAsau/SpeedBackup/releases/latest">下載最新版</a> ·
  <a href="docs/USER_GUIDE.md">使用指南</a> ·
  <a href="docs/FAQ.md">常見問題</a> ·
  <a href="docs/history/RELEASE_NOTES.md">本次更新</a> · <a href="CHANGELOG.md">完整更新日誌</a> ·
  <a href="https://crowdin.com/project/speedbackup">協助翻譯</a>
</p>

## 特色

- **獨立 APK 執行與自動更新**：內嵌 Rust 後端與 Android Dex，從桌面圖示啟動。內建 GitHub Release 新版檢測、簽章驗證與 Root 靜默升級。
- **應用、系統與媒體備份**：批次備份／恢復 APK、Split APK、應用資料、OBB、通話紀錄、簡訊、Wi-Fi 設定與自訂資料夾，並支援完整本機與遠端備份管理。
- **應用狀態與安全守護**：支援 SSAID、權限、AppOps 與電池策略備份還原；採 Rust daemon 獨占 UID 凍結守護與 `SettingsProvider` 安裝驗證策略。
- **本機與遠端**：支援 SMB／WebDAV、區域網路裝置探索、串流備份與還原，以及附帶執行條件的排程備份。
- **跳過未變更項目**：依版本、大小與狀態紀錄判斷是否需要重新備份；異常中斷遺留的暫存封存檔支援背景自動清理。
- **八種語言、兩套介面** — 從設定選擇介面語言和 Miuix 或 Material。主題頁提供配色、對比度及壁紙。
- **懸浮窗與跨版本接回**：提供系統懸浮窗即時進度與預估剩餘時間；切到背景或跨版本重開皆可安全接回進行中的工作，並自動封存異常診斷包。

目前版本：**v1760**。本次新增與修復見 [發行說明](docs/history/RELEASE_NOTES.md) 或 [GitHub Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest)。

## 開始使用

**需求：Android 9 以上、arm64 裝置及 Root 權限（Magisk／KernelSU／KernelSU Next／APatch）。**

1. 從 [Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest) 下載並安裝 `SpeedBackup-v*.apk`。
2. 開啟 SpeedBackup，依引導授予 Root 權限後即自動進入主介面。
3. 長按功能頁的連線狀態，選擇本地、SMB／WebDAV 或已掛載的 OTG。

> **舊版腳本用戶遷移**：直接下載安裝新版獨立 APK 即可使用，先保留原備份，確認新版能讀取既有目錄後再開始還原，無須透過舊版腳本執行線上更新。

GitHub 自動產生的 **Source code** 壓縮檔為原始碼，並非可安裝的手機執行包。完整操作說明見 [使用指南](docs/USER_GUIDE.md)。

## 備份、恢復與管理

先選使用者和位置，再勾選應用、簡訊或通話紀錄。恢復會覆寫資料，請先另存副本。更換遠端帳密後需要重新驗證。

**備份與恢復位置** — OTG 只套用於當前工作階段，管理與統計跟隨同一位置。使用 exFAT，請勿在作業中拔除。FAT32 只能瀏覽。

**排程備份** — 預設略過正在播放音訊的應用。排程可設定補跑與 Live Updates (Android 16+)。查看歷史紀錄可確認延後原因，完成後請核對失敗與未完成項目。 如果這次也要備份播放器，請先暫停播放。磁碟中途斷線時，重新接上並核對日誌後再重試。

## 設定與排查

關閉動態配色並使用一般背景即可自訂主題色。純黑 OLED 需一般深色外觀。可在關於頁查看背景服務與組件版本。

- 功能 → 備份 → 備份應用
- 功能 → 恢復 / 本地恢復 → 恢復備份
- 功能 → 備份管理
- 功能 → 排程備份 → 顯示 Live Updates
- 設定 → 介面語言
- 設定 → 主題
- 設定 → 關於 → 背景服務狀態
- 設定 → 關於 → 事件驅動狀態
- 設定 → 關於 → 內建組件版本

## 遠端登入與還原

- 還原會覆寫所選資料，請先另存副本。成功還原 SSAID 後，建議儘快重啟裝置。
- 變更遠端帳密或位址後，請重新驗證裝置。詳見[遠端登入規則](docs/USER_GUIDE.md#remote-auth)。
- 簽章不符且無法驗證換鑰承接時，會阻擋 AppState 還原。詳見[還原守護](docs/ARCHITECTURE.md#restore-guards)。

## 文件

[全部文件](docs/README.md) · [版本紀錄](CHANGELOG.md)

| 想了解的內容 | 文件 |
|---|---|
| 備份、恢復、遠端連線、外觀與更新 | [使用指南](docs/USER_GUIDE.md) |
| 進階設定欄位 | [設定檔參考](docs/CONFIGURATION.md) |
| 常見問題、日誌與核驗範圍 | [問題排查](docs/FAQ.md) |
| 後端分工、資料格式與相容性 | [架構說明](docs/ARCHITECTURE.md) |
| 從原始碼編譯 | [建置指南](docs/BUILDING.md) · [來源範圍](docs/UPSTREAM_SOURCES.md) |

[保留檔案與手動清理](docs/FAQ.md#retained-files) · [未凍結模式的限制](docs/ARCHITECTURE.md#unfrozen-consistency)

## 原始碼與建置

本專案已附帶 APK／Dex／Rust 所需的上游來源與依賴。依 [建置指南](docs/BUILDING.md) 備妥工具後，直接執行 `./build.ps1`，即可依序建置 Dex、Rust 與 APK；Fork 可產生自己的簽章，無須另外還原上游包。

[GNU tar](third_party/gnu-tar/README.md) · [zstd / tools](docs/UPSTREAM_SOURCES.md)

[Android Samba 完整來源](third_party/samba/README.md)包含上游封存檔、重建腳本與[完整補丁](third_party/samba/speedbackup-samba.patch)。

## 問題回報

請附上版本、重現步驟、截圖及 App 匯出的 `speed_debug` 除錯包。

- [GitHub Issues](https://github.com/YAWAsau/SpeedBackup/issues)
- [Telegram 頻道](https://t.me/yawasau_script)
- QQ 群：`976613477`
- 酷安：[@落葉淒涼TEL](http://www.coolapk.com/u/2277637)

## 鳴謝

感謝所有提供程式碼、想法、測試與文件協助的貢獻者。

<details>
<summary>查看貢獻者與貢獻內容</summary>

App 內可從「關於 → 鳴謝」查看頭像與貢獻說明；說明跟隨介面語言，名稱保留原樣。

| 貢獻者 | 貢獻內容 |
|--------|----------|
| [kmou424](https://github.com/kmou424)(臭批老k) | 提供部分驗證函數思路 |
| skkk-10p | 提供早期 native static 支持 |
| 雨季少年 | 提供早期 Samba 構建與伺服器支持，遠端備份思路發起者 |
| h1jacker | 提供自動發現 WebDAV 方案，以及早期各種構建支持 |
| [雄氏老方](http://www.coolapk.com/u/665894)(屑老方) | 提供自動更新腳本方案 |
| [sakuradairong](https://github.com/sakuradairong)(雨季騷年/胖子老陳) | 新增 WebDAV / SMB 功能與測試 |
| [XayahSuSuSu](https://github.com/XayahSuSuSu) | 數據備份 App 作者，提供 SELinux context 與腳本早期 Dex 支持 |

`文檔編輯：Petit-Abba, YuKongA`

</details>

第三方元件及授權見 [開源授權說明](docs/OPEN_SOURCE_LICENSES.md)。

## 支持與授權

如果 SpeedBackup 對你有幫助，歡迎 [贊助支持](https://paypal.me/YAWAsau?country.x=TW&locale.x=zh_TW)。

本專案採用 [GNU GPL v3.0](LICENSE)，第三方元件依各自授權條款提供。
