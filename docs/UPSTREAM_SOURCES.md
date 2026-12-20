# 內附上游來源

本專案直接附帶建置 APK、Dex、Rust 所需的上游來源與依賴。Clone 或解壓完整專案後，依 [建置指南](../BUILDING.md) 執行 `./build.ps1`，不需要另外下載上游包、還原或上傳 Release 附件。

## 包含內容

- `rust/vendor/`：Rust 固定依賴及授權。
- `webview/third_party/`、`dex/third_party/`：APK／Dex 的第三方建置依賴。
- `third_party/opencc-phrases/`、`third_party/ui/`：簡繁轉換詞組及介面相關來源。
- `compat/`：原生相容性來源。
- 對應建置腳本、修補檔、授權與來源紀錄一併保留。

## 排除內容

建置時沿用 `tools/zstd`、`tools/smbclient` 和 `tools/tar`。這三項工具的來源樹不在專案包內，根目錄建置不會重新編譯它們。版本與授權資訊見授權索引。

## 完整性與打包

`source-package.json` 列出全部隨附來源；`upstream-sources.json` 核對隨附上游的逐檔 SHA-256。歷史檔名 `restore_upstream.py` 現在只作本機完整性檢查，不下載、不解壓。

執行 `./package_source.ps1` 預設包含全部隨附上游來源。純源碼包不包含 `tools/` 執行檔；提交 GitHub 請使用完整專案包。SDK、NDK、JDK、Rust 工具鏈與 Gradle 平台依賴仍須按建置指南準備，首次建置可能連網。

## Android smbclient 對應源碼

下載 [Android SMB 0.3.18 完整源碼](https://github.com/YAWAsau/Android-_SMB_For_KSU/releases/download/0.3.18/smbdwebui-v0.3.18-full-source.zip)（SHA-256 為 `0d4b401c8c874fea1bf0b65ba62998d80500db2526072074c11bdc4f55e9edc2`）。其中的 `build/samba-90457660.tar.gz`、Android 建置腳本及補丁是用戶端的基底。另需本版 [用戶端輸出補丁](../ci/patch_smbclient_output.py)。

解壓到 `smb-source` 後，從本專案根目錄執行以下指令。請依建置包說明配置 NDK、MSYS2 與 ADB。

```powershell
python ci/patch_smbclient_output.py smb-source/build
./smb-source/build/build.ps1 -BuildScope client -BuildProfile size
```

套用後 `source3/client/client.c` 的預期 SHA-256 為 `1f3c600663bda073f210ca842e42fde739135a2807ea9b61f53c7e7744a705af`。例行傳輸訊息可用 `-d 2` 查看。
