# SpeedBackup

[繁體中文](../../README.md) · [简体中文](README.zh-CN.md) · [English](README.en.md) · [Русский](README.ru.md) · [Bahasa Indonesia](README.id.md) · [Português (Brasil)](README.pt-BR.md) · [Español](README.es.md) · [日本語](README.ja.md)

Alat pencadangan dan pemulihan aplikasi serta data Android.

**Android 9+ · arm64 · Root** (Magisk / KernelSU / KernelSU Next / APatch)

[SpeedBackup v1760 APK](https://github.com/YAWAsau/SpeedBackup/releases/download/v1760/SpeedBackup-v1760.apk) · [GitHub Releases](https://github.com/YAWAsau/SpeedBackup/releases/latest) · [Bantu terjemahkan (Crowdin)](https://crowdin.com/project/speedbackup)

1. Instal APK dari GitHub Releases, buka SpeedBackup, lalu berikan akses root.
2. Tekan lama status koneksi di tab fitur untuk memilih penyimpanan lokal, SMB/WebDAV, atau drive OTG yang terpasang.
3. Pilih APK saja atau aplikasi beserta datanya. Untuk memulihkan dari OTG, pilih drive lalu gunakan pemulihan lokal.

## Pencadangan, pemulihan, dan pengelolaan

Periksa pengguna Android dan lokasi tujuan. Pilih aplikasi, SMS, MMS, atau riwayat panggilan. Simpan salinan terpisah sebelum memulihkan karena data dapat tertimpa. Verifikasi ulang server setelah mengganti akun atau kata sandi.

**Lokasi pencadangan dan pemulihan** — Pilihan OTG hanya berlaku untuk sesi ini, termasuk pengelolaan cadangan dan statistik. Gunakan exFAT dan jangan cabut drive sebelum selesai. FAT32 hanya dapat dijelajahi.

**Pencadangan terjadwal** — Secara default, aplikasi yang sedang memutar audio dilewati. Jadwal mendukung percobaan ulang dan Live Updates (Android 16+). Periksa riwayat untuk mengetahui alasan penundaan dan lihat ringkasan untuk tugas yang gagal atau belum selesai. Jika ingin menyertakan pemutar audio dalam cadangan, jeda pemutaran terlebih dahulu. Jika drive terputus, sambungkan kembali dan periksa log sebelum mencoba lagi.

## Delapan bahasa dan dua gaya antarmuka

Pilih bahasa serta gaya Miuix atau Material di setelan. Buka tema untuk mengatur warna, kontras, dan wallpaper. Pilih latar statis dan matikan warna dinamis untuk mengatur warna tema. Hitam murni OLED tersedia dalam tema gelap biasa. Buka Tentang untuk melihat layanan latar dan versi komponen.

## Setelan dan diagnostik

- Fitur → Cadangkan → Cadangkan aplikasi
- Fitur → Pulihkan / Pemulihan lokal → Pulihkan cadangan
- Fitur → Pengelola cadangan
- Fitur → Pencadangan terjadwal → Tampilkan Live Updates
- Setelan → Bahasa antarmuka
- Setelan → Tema
- Setelan → Tentang → Layanan latar belakang
- Setelan → Tentang → Status pemrosesan peristiwa
- Setelan → Tentang → Versi komponen bawaan

[SMB / WebDAV](../USER_GUIDE.md#remote-auth) · [Wi-Fi / SMS / MMS](../TELEPHONY_WIFI.md#使用) · [AppState](../ARCHITECTURE.md#restore-guards)

[Panduan teknis dalam bahasa Tionghoa Tradisional](../USER_GUIDE.md) · [FAQ](../FAQ.md) · [GitHub Issues](https://github.com/YAWAsau/SpeedBackup/issues)

## Kontributor dan lisensi

[SpeedBackup](../../README.md#鳴謝) · [GNU GPL v3.0](../../LICENSE) · [Samba](../../third_party/samba/README.md) · [GNU tar](../../third_party/gnu-tar/README.md) · [Build](../BUILDING.md) · [v1760](../history/RELEASE_NOTES.md#v1760)
