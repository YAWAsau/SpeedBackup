# 設定檔參考

[返回首頁](../README.md) · [使用指南](USER_GUIDE.md) · [設定參考](CONFIGURATION.md) · [常見問題](FAQ.md) · [架構說明](ARCHITECTURE.md)

[繁體中文](../README.md) · [简体中文](i18n/README.zh-CN.md) · [English](i18n/README.en.md) · [Русский](i18n/README.ru.md) · [Bahasa Indonesia](i18n/README.id.md) · [Português (Brasil)](i18n/README.pt-BR.md) · [Español](i18n/README.es.md) · [日本語](i18n/README.ja.md)

## 進階：設定檔欄位參考

一般操作請在 App 的「備份設定」或「恢復設定」調整並儲存，不必手動編輯檔案。目前使用 `backup_settings.json`。升級時若尚無 JSON 設定，App 會自動轉換現有的 `backup_settings.conf`，成功後嘗試將舊檔改名留存。要從另一份設定還原或移轉至其他手機，請使用「匯出／匯入設定」。下表列出欄位供查閱。請勿在工作執行中或編輯頁仍有草稿時從外部改寫設定檔。

舊版設定中的 `update` 與 `cdn` 會在遷移時移除。現行 APK 的更新操作請見[使用指南](USER_GUIDE.md)。

| 設定項 | 說明 | 常用值 / 預設 |
|--------|------|---------------|
| `low_battery_mode` | 低電量行為：`1` 強制拒絕、`2` 不提示繼續、留空在開始時由 App 提示確認 | 留空 |
| `notification_enable` | 狀態欄通知與進度條：`1` 開啟、`0` 關閉 | `1` |
| `Shell_LANG` | 空值跟隨系統。繁中 `0`、簡中 `1`、英文 `en`、俄文 `ru`、印尼文 `id`、巴西葡萄牙文 `pt-BR`、西班牙文 `es`、日文 `ja` | 留空 |
| `skip_playing_audio` | 手動及排程備份、恢復時略過正在播放音訊的應用。關閉可能中斷播放 | `1` |
| `backup_location` | `local` 本地或 `remote` 遠端。臨時 OTG 選擇不寫入此欄 | `local` |
| `local_parallel_apps` | 本地作業的應用並行數，實際可用性依工作類型而定 | `1` |
| `remote_address_mode` / `remote_tracking_preference` | 連線位址模式與追蹤偏好。裝置識別由驗證流程維護，請在介面操作 | `manual` / `auto` |
| `display_control_mode` | 備份與恢復期間自動息屏。`power` 短按電源鍵切換，不支援時改用 `volume` 音量上鍵亮屏、下鍵息屏。無法監聽喚醒按鍵時保持亮屏 | `power` |
| `Output_path` | 自定義備份輸出位置，支援相對路徑 | 空 |
| `Backup_suffix` | 自定義備份目錄後綴，支援日期時間變數 | 空 |
| `list_location` | 自定義 `appList.txt` 位置 | 空 |
| `mount_point` | 屏蔽外部掛載點，多個用 `\|` 分隔 | 自訂 |
| `user` | 指定 Android 使用者 ID，例如 `0`、`999`；留空時自動判斷或詢問 | `0` |
| `Backup_Mode` | `1` 應用 + 資料、`0` 僅安裝包 | `1` |
| `Background_apps_ignore` | 正在運行中的應用：`1` 忽略、`0` 嘗試停止後備份 | `0` |
| `Custom_path` | 自定義備份路徑，每行一個絕對路徑 | 依需求 |
| `blacklist_mode` | 黑名單：`1` 完全忽略、`0` 僅備份安裝包 | `0` |
| `blacklist` | 黑名單應用包名，每行一項；列表生成會忽略註解中的包名 | 空 |
| `whitelist` | 預裝應用白名單，每行一項；不覆蓋黑名單優先順序 | 依需求 |
| `system` | 系統應用白名單 | 依需求 |
| `Compression_method` | App 資料使用 `zstd` 或 `tar`；一般 Media／自定義目錄另走 tar 僅打包 | `zstd` |
| `Zstd_level` | 壓縮等級 `1`～`22`；`20`～`22` 會啟用 ultra | `6` |
| `Zstd_threads` | 一般壓縮執行緒 `0`～`64`；`0` 自動使用可用核心 | 新建與缺少欄位補齊均為 `0` |
| `Zstd_small_max_bytes` | 已知 tar 輸入不超過此大小時使用小檔執行緒；`0` 關閉切換 | `1048576`（1 MiB） |
| `Zstd_small_threads` | 小檔使用的執行緒數，與 `--single-thread` 不同 | `1` |
| `Zstd_size_hint` | 使用既有大小計畫提供壓縮提示，不另外掃描 | `1` |
| `rgb_a` / `rgb_b` / `rgb_c` | 執行日誌文字的主色與輔色，使用 256 色 ANSI 編號 | `220` / `51` / `213` |
| `remote_type` | 遠端備份類型：`webdav`、`smb`，留空不啟用 | 空 |
| `smb_url` | SMB 伺服器地址，例如 `smb://192.168.1.100/Backup` | 空 |
| `smb_remote_user` | SMB 認證用戶名 | 空 |
| `smb_remote_pass` | SMB 認證密碼 | 空 |
| `webdav_url` | WebDAV 地址，例如 `http://192.168.1.100:8080/dav/` | 空 |
| `webdav_remote_user` | WebDAV 認證用戶名 | 空 |
| `webdav_remote_pass` | WebDAV 認證密碼 | 空 |
| `remote_stream` | 流式備份：`1` 邊壓邊傳、`0` 先本地備份再上傳 | `0` |
| `remote_keep_local` | 非流式上傳成功後：`1` 保留本地資料包、`0` 刪除；不會讓流式備份額外保存整包 | `0` |
| `remote_upload_per_app` | 每個 App 備份後立即上傳，非流式模式下節省空間 | `0` |

### 清單與舊設定

`Backup_user_data`、`Backup_obb_data` 已不提供獨立開關。請在應用清單選擇「僅 APK」或「完整」。通訊和自訂資料夾使用當次選取清單，`backup_messages`、`backup_calllogs`、`backup_media`、`restore_messages`、`restore_calllogs` 為內部相容欄位，不是一般設定表單中的獨立按鈕。選取 OTG 後，統計、管理及本地恢復皆使用該裝置。不要把本輪掛載路徑填回長期設定。

診斷日誌集中於 `/data/user/<Android 使用者 ID>/io.github.yawasau.speedbackup.webview/files/.speedbackup/debug`，成功封存後保留最新 10 份；使用中的封存檔暫不刪除。不再於備份／恢復入口旁建立 `log/`，舊日誌檔保留供使用者自行處理。
