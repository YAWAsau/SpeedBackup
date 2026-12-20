# SpeedBackup

[繁體中文](README.md) · [简体中文](README.zh-CN.md) · [English](README.en.md)

Android 應用與資料備份工具，提供原生 App 介面、本地備份及 SMB／WebDAV 遠端備份。

<p align="center">
 <a href="https://deepwiki.com/YAWAsau/SpeedBackup"><img src="https://deepwiki.com/badge.svg" alt="Ask DeepWiki" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/stargazers"><img src="https://img.shields.io/github/stars/YAWAsau/SpeedBackup?label=stars&style=flat-square" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/releases"><img src="https://img.shields.io/github/downloads/YAWAsau/SpeedBackup/total?style=flat-square" /></a>
 <a href="https://github.com/YAWAsau/SpeedBackup/releases/latest"><img src="https://img.shields.io/github/v/release/YAWAsau/SpeedBackup?label=release&style=flat-square" /></a>
 <a href="https://choosealicense.com/licenses/gpl-3.0"><img src="https://img.shields.io/github/license/YAWAsau/SpeedBackup?label=License&style=flat-square" /></a>
 <a href="https://t.me/yawasau_script"><img src="https://img.shields.io/badge/Follow-Telegram-blue.svg?logo=telegram&style=flat-square" /></a>
</p>

<p align="center">
  <a href="https://github.com/YAWAsau/SpeedBackup/releases/latest">下載最新版</a> ·
  <a href="docs/USER_GUIDE.md">使用指南</a> ·
  <a href="docs/FAQ.md">常見問題</a> ·
  <a href="RELEASE_NOTES.md">本次更新</a> · <a href="CHANGELOG.md">完整更新日誌</a>
</p>

## 特色

- **獨立 APK 執行與自動更新**：內嵌 Rust 後端與 Android Dex，從桌面圖示啟動。內建 GitHub Release 新版檢測、簽章驗證與 Root 靜默升級。
- **應用、系統與媒體備份**：批次備份／恢復 APK、Split APK、應用資料、OBB、通話紀錄、簡訊、Wi-Fi 設定與自訂資料夾，並支援完整本機與遠端備份管理。
- **應用狀態與安全守護**：支援 SSAID、權限、AppOps 與電池策略備份還原；採 Rust daemon 獨占 UID 凍結守護與 `SettingsProvider` 安裝驗證策略。
- **本機與遠端**　支援 SMB／WebDAV、區域網路裝置探索、串流備份與還原，以及附帶執行條件的排程備份。
- **跳過未變更項目**：依版本、大小與狀態紀錄判斷是否需要重新備份；異常中斷遺留的暫存封存檔支援背景自動清理。
- **三種語言、兩套介面**　可切換繁體中文、簡體中文及英文，選用 Material 3 或 Miuix，支援深淺色與自訂桌布。
- **懸浮窗與跨版本接回**：提供系統懸浮窗即時進度與 預估剩餘時間；切到后台或跨版本重開皆可安全接回進行中的工作，並自動封存異常診斷包。

目前版本：**v1683**。本次新增與修復見 [發行說明](RELEASE_NOTES.md) 或 [GitHub Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest)。

## 開始使用

**需求：Android 9 以上、arm64 裝置及 Root 權限（Magisk／KernelSU／KernelSU Next／APatch）。**

1. 從 [Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest) 下載並安裝 `SpeedBackup-v*.apk`。
2. 開啟 SpeedBackup，依引導授予 Root 權限後即自動進入主介面。
3. 在「設定 → 備份設定」選擇備份位置與項目，儲存後到「功能」頁開始備份或恢復。

> **舊版腳本用戶遷移**：直接下載安裝新版獨立 APK 即可使用，先保留原備份，確認新版能讀取既有目錄後再開始還原，無須透過舊版腳本執行線上更新。

GitHub 自動產生的 **Source code** 壓縮檔為原始碼，並非可安裝的手機執行包。完整操作說明見 [使用指南](docs/USER_GUIDE.md)。

## 遠端登入與還原

- SMB 填入帳號後，若伺服器將連線降級為訪客或匿名，驗證就會失敗。要使用允許匿名的共享，請把帳號和密碼都留空。
- WebDAV 具名登入需要伺服器發出 Basic 或 Digest 驗證挑戰。公開目錄若免登入即可列出，程式無法確認密碼是否正確。
- 更改帳號、密碼或位址後，請先重新驗證裝置，再執行遠端作業。使用排程前建議先手動測試。本機備份不受影響。
- 還原會覆寫選取的資料，請先保留副本。安裝由 Rust 呼叫 Android 软件包管理器，仍保留 Binder 驗證與中斷復原。簽章不相符且無法證明換鑰承接時，會阻擋應用狀態還原。

## 文件

| 想了解的內容 | 文件 |
|---|---|
| 備份、恢復、遠端連線、外觀與更新 | [使用指南](docs/USER_GUIDE.md) |
| 進階設定欄位 | [設定檔參考](docs/CONFIGURATION.md) |
| 常見問題、日誌與核驗範圍 | [問題排查](docs/FAQ.md) |
| 後端分工、資料格式與相容性 | [架構說明](docs/ARCHITECTURE.md) |
| 從原始碼編譯 | [建置指南](BUILDING.md) · [來源範圍](docs/UPSTREAM_SOURCES.md) |

## 原始碼與建置

本專案已附帶 APK／Dex／Rust 所需的上游來源與依賴。依 [建置指南](BUILDING.md) 備妥工具後，直接執行 `./build.ps1`，即可依序建置 Dex、Rust 與 APK；Fork 可產生自己的簽章，無須另外還原上游包。

busybox、zstd、SMB、tar 的原始碼及建置目錄不包含在此包，`tools/` 必要執行檔仍保留。詳見 [來源範圍](docs/UPSTREAM_SOURCES.md)。

修改版 Samba 的對應原始碼、補丁與重建說明另附於 [v1683 發行頁](https://github.com/YAWAsau/SpeedBackup/releases/tag/v1683) 的 `Samba-SpeedBackup-v1683.zip`。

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

## 保留檔案與手動清理

遇到同名檔案時，請先檢查 `.speedbackup-conflict-*` 的內容。系統刻意保留這些檔案，不會自動刪除。等所有備份、還原與交接結束，確認新檔完整且舊檔已另存後，才可手動移除不再需要的副本。

下載後若診斷出現 `STAGE_RETAINED`，請核對日誌中的路徑。舊版 `.sb_download_retired-*` 可能因權限、擁有者或目錄深度而保留。確認沒有工作使用該目錄且不再需要內容後，才可手動清除該目錄。不要修改整個備份目錄的權限。`STAGE_DEFERRED` 表示已到本次清理上限，下次再繼續。

## 還原與守護

- 成功還原 SSAID 後，請儘快重啟裝置，讓系統重新載入設定。守護只追蹤本次開機期間成功還原且身分符合的應用。守護寫回前會重新檢查檔案，仍無法與系統的寫入完全互斥。
- 舊核心還原使用中的輸入法時，若無法確認程序已停止，會停止該應用的還原。可先切換其他輸入法再重試。
- 還原前檢查套件與程序身分。若程序重新啟動，會重新核對守護狀態，無法確認安全寫入時停止該項。系統應用、共用 UID、桌面與輸入法另有保護。
- 亮屏偽裝期間會監看支援音量鍵的輸入裝置，包括外接鍵盤。舊核心若不支援事件過濾，程式會丟棄其他按鍵事件，不記錄按鍵內容。

## 未凍結模式的一致性提醒

目錄指紋僅供警告，不能作為完整性證明。

目錄指紋比對檔名、目錄結構與檔案中繼資料，不讀取整份內容。若同大小覆寫發生在同一個檔案系統時間刻度，時間戳可能沒有變化，外接儲存裝置尤其常見。需要完整一致性時請先關閉應用。外部資料的 `Backup_*` 排除規則與 tar 相同，作用於所有深度。未凍結打包不因服務換代而重傳。還原清除前仍會確認原始服務，清除後僅在沒有凍結租約且檢查通過時接受接手的服務，不會再次送出清除請求。
