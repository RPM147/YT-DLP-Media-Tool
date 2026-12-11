# RPM's Media Tool (v3)

[English](README.md) | **Türkçe**

![Rust](https://img.shields.io/badge/Rust-2024-orange?style=for-the-badge&logo=rust)
![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?style=for-the-badge&logo=tauri)
![Svelte](https://img.shields.io/badge/Svelte-5-FF3E00?style=for-the-badge&logo=svelte)
![License](https://img.shields.io/badge/License-MIT-green?style=for-the-badge)

**RPM's Media Tool**, YouTube ve `yt-dlp` destekli yüzlerce platformdan yüksek kalitede video/ses indirme, oynatma listesi yönetimi ve transkript arşivleme için geliştirilen modern bir masaüstü uygulamasıdır.

> **Geliştirme Durumu (v3.0 — Aktif Geçiş):** Proje, eski Python + PyQt6 sürümünden **Rust + Tauri v2 + Svelte 5** mimarisine yeniden yazılmaktadır. Eski Python sürümüne [`legacy-python-v2.3`](https://github.com/RPM147/YT-DLP-Media-Tool/tree/legacy-python-v2.3) git etiketinden ulaşabilirsiniz.

---

## Mimari & Teknoloji Yığını

- **Masaüstü Kabuğu & Backend:** Rust (edition 2024) + Tauri v2 + Tokio
- **Arayüz (Frontend):** Svelte 5 (Runes) + TypeScript + Tailwind CSS v4 + Vite
- **Tema & Dil:** Catppuccin Mocha (koyu) / Latte (açık) + özel vurgu rengi + **EN (varsayılan) / TR** i18n
- **Kalıcılık:** SQLite (`rusqlite` bundled, WAL modu) + atomik `settings.json` (eski `~/.mediafetch_*` ayar ve geçmiş verilerinden otomatik içe aktarma)
- **Süreç Yönetimi:** Shell çağrısı olmadan doğrudan `tokio::process` yürütme + Windows Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) ile süreç ağacını anında temiz sonlandırma
- **Hibrit Araç Yönetimi:** `yt-dlp`, `ffmpeg`, `ffprobe`, `ffplay` ve `deno` yerel/PATH keşfi + eksik araçları `%APPDATA%/RPMsMediaTool/bin` altına SHA256 doğrulamasıyla indirme ve güncelleme

---

## Geçiş Yol Haritası & Mevcut Durum

| Faz | Kapsam | Durum |
|---|---|---|
| **Faz 0** | Git arşivi (`legacy-python-v2.3`), MSVC toolchain, Tauri v2 + Svelte 5 + Tailwind v4 iskeleti | Tamamlandı |
| **Faz 1** | `error`, Win32 Job Object `process`, hibrit `tools`/`updater` (SHA256), SQLite `storage` ve legacy import | Tamamlandı |
| **Faz 2** | `yt-dlp` çekirdek motoru (format/kırpma/altyazı/metadata argümanları, `--progress-template` ayrıştırıcı, tarayıcı çerezleri & `COOKIE_DB_LOCKED`, `Channel` akışı, arama & playlist) | Tamamlandı |
| **Faz 3** | Kalıcı paralel indirme kuyruğu (`1..4`), zamanlayıcı, HTML5/`ffplay` oynatıcı, sistem tepsisi & görev çubuğu ilerleme çubuğu | Tamamlandı |
| **Faz 4** | Transkript arşivleme motoru Rust portu (`both`/`txt`/`md`, zaman damgaları, `metadata-only`, format-aware resume, ardışık kuyruk, önizleme & arama) | Tamamlandı |
| **Faz 5** | 7 sayfalık modern Svelte 5 arayüzü (İndir, Kuyruk, Arama, Transkriptler, Oynatıcı, Geçmiş, Günlükler), diyaloglar, Catppuccin Mocha/Latte + EN/TR i18n | Tamamlandı |
| **Faz 6** | Uçtan uca doğrulama, canlı iptal/kuyruk/transkript duman testleri ve performans profilleme | Tamamlandı |
| **Faz 7** | Windows NSIS kurulum paketi dağıtımı, temiz ortam doğrulaması ve legacy temizliği | Sırada |

---

## Geliştirme Ortamı Kurulumu (Windows)

### Gereksinimler

- **Rust** (`rustup` — proje kökündeki `rust-toolchain.toml` ile `stable-x86_64-pc-windows-msvc` otomatik seçilir)
- **Visual Studio 2022 Build Tools** (*Desktop development with C++* — `MSVC v143` + Windows 10/11 SDK)
- **Node.js** (v20+ / npm)
- **WebView2 Runtime** (Windows 10/11'de yerleşik gelir)
- *(Opsiyonel)* Sistem `PATH`'inde veya repo kökünde `yt-dlp`, `ffmpeg`, `ffprobe`, `ffplay`, `deno` — uygulama yoksa yönetilen AppData klasörüne indirip doğrulayabilir.

### Kurulum ve Çalıştırma

```bash
git clone https://github.com/RPM147/YT-DLP-Media-Tool.git
cd YT-DLP-Media-Tool
npm install
npm run tauri dev
```

### Doğrulama ve Test Komutları

```bash
# Frontend tip kontrolü, birim testleri ve üretim derlemesi
npm run check
npm run test
npm run build

# Rust biçimlendirme, birim/IPC testleri ve Clippy (src-tauri içinde)
cd src-tauri
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings

# Opsiyonel canlı internet duman testi matrisi (gerçek yt-dlp / ffmpeg / ffprobe / ffplay / deno)
cargo test --test phase6_live_smoke -- --ignored --test-threads=1 --nocapture
```

---

## Proje Yapısı

```text
YT-DLP-Media-Tool/
├── src/                        # Svelte 5 + TypeScript + Tailwind CSS v4 arayüzü
│   ├── App.svelte              # Kabuk, pencere geneli sürükle-bırak, tekil abonelik yönetimi
│   ├── app.css                 # Catppuccin Mocha/Latte değişkenleri + dinamik vurgu rengi
│   ├── lib/
│   │   ├── api/                # %100 tip-güvenli Tauri v2 invoke/Channel IPC & yerel köprü
│   │   ├── i18n/               # EN (varsayılan) / TR sözlükleri & reaktif t() yardımcısı
│   │   ├── stores/             # Svelte 5 Runes store'ları (settings, tools, downloads, queue, transcripts, history, logs, toast, ui)
│   │   └── components/         # Sidebar, ToolStatusBanner, OptionsCard, SpeedGraph, ToastHost & 4 diyalog
│   └── pages/                  # İndir, Kuyruk, Arama, Transkriptler, Oynatıcı, Geçmiş, Günlükler
├── src-tauri/
│   ├── tauri.conf.json         # Tauri v2 uygulama ve bundler yapılandırması
│   ├── capabilities/           # Minimum yetkili Tauri v2 izinleri
│   └── src/
│       ├── error.rs            # Serileştirilebilir AppError sözleşmesi
│       ├── process/            # Async alt süreç akışı & Win32 Job Object koruması
│       ├── tools/              # yt-dlp / ffmpeg / deno keşif ve SHA256 güncelleyici
│       ├── storage/            # Atomik settings.json + SQLite (WAL) + legacy import
│       ├── ytdlp/              # Güvenli argüman üretici, progress parser, çerezler
│       ├── queue/              # Kalıcı paralel indirme havuzu, toplu içe aktarma, zamanlayıcı
│       ├── player/             # HTML5 akış seçici & harici ffplay başlatıcı
│       ├── transcripts/        # VTT/SRT ayrıştırıcı, resume/repair IO, servis, ardışık kuyruk & önizleme/arama
│       ├── tray.rs             # Sistem tepsisi, tepsiye küçültme, görev çubuğu ilerlemesi, bildirimler
│       └── commands/           # Tauri IPC komut katmanı
├── rust-toolchain.toml         # Sabitlenmiş MSVC Rust araç zinciri
├── README.md                   # İngilizce ana dokümantasyon
└── LICENSE                     # MIT Lisansı
```

---

## Teşekkürler

- **[yt-dlp](https://github.com/yt-dlp/yt-dlp)** — video/ses indirme, meta veri ve alt yazı çıkarma motoru.
- **[FFmpeg](https://ffmpeg.org/)** — medya birleştirme, dönüştürme, kırpma ve `ffplay` oynatma altyapısı.
- **[Deno](https://deno.com/)** — `yt-dlp` YouTube JS runtime desteği.
- **[yt-dlp-video-transcripts](https://github.com/aliyasinozyuksel/yt-dlp-video-transcripts)** (Ali Yasin Özyüksel) — transkript arşivleme akışının temel mantığı ve referansı.

---

## Lisans & Yasal Uyarı

Bu proje [MIT Lisansı](LICENSE) altında dağıtılmaktadır.

Bu araç yalnızca kişisel kullanım, eğitim ve açık kaynak geliştirme amacıyla tasarlanmıştır. İndirme veya transkript arşivleme işlemlerini yalnızca kendi içerikleriniz, kullanım izniniz olan içerikler veya ilgili platformun hizmet şartları ve yerel mevzuatın izin verdiği kapsamda gerçekleştirin. Tüm sorumluluk son kullanıcıya aittir.
