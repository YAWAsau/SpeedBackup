# SpeedBackup

[繁體中文](../../README.md) · [简体中文](README.zh-CN.md) · [English](README.en.md) · [Русский](README.ru.md) · [Bahasa Indonesia](README.id.md) · [Português (Brasil)](README.pt-BR.md) · [Español](README.es.md) · [日本語](README.ja.md)

Android アプリとデータのバックアップ・復元ツールです。

**Android 9+ · arm64 · Root** (Magisk / KernelSU / KernelSU Next / APatch)

[SpeedBackup v1760 APK](https://github.com/YAWAsau/SpeedBackup/releases/download/v1760/SpeedBackup-v1760.apk) · [GitHub Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest) · [翻訳に協力 (Crowdin)](https://crowdin.com/project/speedbackup)

1. GitHub Releases の APK をインストールし、SpeedBackup を開いて root 権限を許可します。
2. 機能タブで接続状態を長押しし、内部ストレージ、SMB／WebDAV、またはマウント済みの OTG ドライブを選びます。
3. APK のみ、またはデータを含む完全なバックアップを選べます。OTG から復元するときはドライブを選んでからローカル復元を開きます。

## バックアップと復元、管理

Android ユーザーと保存先を確認してから、アプリ、メッセージ、通話履歴を選択します。復元するとデータが上書きされることがあるため、別の場所にもコピーを保存してください。アカウントやパスワードを変更した場合は再認証が必要です。

**バックアップ先と復元元** — OTG の選択は現在のセッションだけに適用され、管理画面と統計にも反映されます。exFAT を推奨します。作業が終わるまで取り外さないでください。FAT32 は閲覧のみ可能です。

**スケジュールバックアップ** — 初期設定では音声を再生中のアプリをスキップします。スケジュールでは再実行と Live Updates (Android 16+) を設定できます。延期の理由は履歴で、失敗や未完了の項目は結果画面で確認してください。 音楽アプリもバックアップに含めたい場合は、先に再生を一時停止してください。ドライブが切断された場合は、再接続してログを確認してから再試行してください。

## 8 言語と 2 種類の UI

設定で表示言語と Miuix または Material を選びます。テーマ画面で色、コントラスト、壁紙を調整できます。 通常の背景を選んでダイナミックカラーをオフにすると、テーマ色を指定できます。OLED 向けの純黒表示は通常のダークテーマで利用できます。アプリ情報でバックグラウンドサービスと各コンポーネントのバージョンを確認できます。

## 設定と診断

- 機能 → バックアップ → アプリをバックアップ
- 機能 → 復元 / ローカル復元 → バックアップを復元
- 機能 → バックアップ管理
- 機能 → スケジュールバックアップ → ライブ アップデートを表示
- 設定 → 表示言語
- 設定 → テーマ
- 設定 → このアプリについて → バックグラウンドサービスの状態
- 設定 → このアプリについて → イベント駆動の状態
- 設定 → このアプリについて → 内蔵コンポーネントのバージョン

[SMB / WebDAV](../USER_GUIDE.md#remote-auth) · [Wi-Fi / SMS / MMS](../TELEPHONY_WIFI.md#使用) · [AppState](../ARCHITECTURE.md#restore-guards)

[技術資料（繁体字中国語）](../USER_GUIDE.md) · [FAQ](../FAQ.md) · [GitHub Issues](https://github.com/YAWAsau/SpeedBackup/issues)

## 貢献者とライセンス

[SpeedBackup](../../README.md#鳴謝) · [GNU GPL v3.0](../../LICENSE) · [Samba](../../third_party/samba/README.md) · [GNU tar](../../third_party/gnu-tar/README.md) · [Build](../BUILDING.md) · [v1760](../history/RELEASE_NOTES.md#v1760)
