# RPM's Media Tool v3.7

[English](README.md) | **Türkçe**

Windows x64’te video ve ses indirin, indirmeleri kurallarla klasörlere ayırın ve toplu işleri zamanlayın. Transkript arşivinizde aradığınız bölümü bulun, o noktadan oynatın veya klibi FFmpeg Stüdyosunda düzenleyin. 3.7.0 sürümü Rust, Tauri v2 ve Svelte 5 kullanır. Varsayılan dil İngilizcedir. **Settings → General → Language** bölümünden Türkçeyi seçebilirsiniz.

Her sürümdeki yenilikleri ve hata düzeltmelerini [değişiklik günlüğünde](CHANGELOG.md) bulabilirsiniz.

## Windows kurulumu

1. [v3.7.0 sürümünden](https://github.com/RPM147/YT-DLP-Media-Tool/releases/tag/v3.7.0) [Windows x64 kurulum paketini](https://github.com/RPM147/YT-DLP-Media-Tool/releases/download/v3.7.0/RPMs-Media-Tool_3.7.0_x64-setup.exe) ve [SHA256 özetini](https://github.com/RPM147/YT-DLP-Media-Tool/releases/download/v3.7.0/RPMs-Media-Tool_3.7.0_x64-setup.exe.sha256) indirin. Çalıştırmadan önce dosyayı doğrulayın. NSIS kurulumunda İngilizce veya Türkçe seçin. Kurulum geçerli kullanıcıya yapılır. WebView2 eksikse kurulum programı gerekli yükleyiciyi indirir.
2. **RPM's Media Tool** uygulamasını açın. Üstte eksik araç uyarısı görürseniz **Eksiklerin Tümünü Kur** seçeneğine tıklayın. Bu işlem internet bağlantısı gerektirir. FFmpeg arşivi `ffmpeg`, `ffprobe` ve `ffplay` araçlarını birlikte kurar.
3. **Ayarlar → Araçlar & Güncelleme** bölümünden araç yollarını ve sürümlerini kontrol edin. Uygulamanın sürümünü GitHub'daki son sürümle karşılaştırmak için **Güncellemeleri Denetle** düğmesine tıklayın. Yönetilen `yt-dlp` kopyasını güncellemek için yanındaki **Yeniden Kur / Güncelle** düğmesini kullanın. Uygulama açıkken günde bir kez GitHub'a yeni `yt-dlp` sürümü olup olmadığını sorar ve varsa üstte haber verir. Siz **Güncelle** düğmesine tıklamadan hiçbir şey kurulmaz. Uygulamanın yeni sürümleri de aynı şekilde denetlenir ve bildirilir. İki denetimi de bu bölümden kapatabilirsiniz.
4. **İndir** sayfasına bir bağlantı yapıştırın, biçimi ve çıktı klasörünü seçin. **Şimdi İndir** veya **Kuyruğa Ekle** düğmesine tıklayın.

Kurulum paketi dijital imza taşımaz. İndirme klasöründe aşağıdaki PowerShell komutunu çalıştırın ve sonucu özet dosyasındaki ilk değerle karşılaştırın. Beş harici araç ayrıca kurulur ve birkaç yüz MiB ek alan gerektirebilir.

```powershell
Get-FileHash -Algorithm SHA256 .\RPMs-Media-Tool_3.7.0_x64-setup.exe
```

### Araçların seçim sırası

Uygulama aşağıdaki sırayla arar ve bulduğu ilk çalıştırılabilir dosyayı kullanır.

1. **Araçlar & Güncelleme** bölümünde belirtilen özel yol
2. Uygulamanın EXE dosyasının bulunduğu klasör
3. `%APPDATA%\RPMsMediaTool\bin`
4. Sistem `PATH` değişkenindeki klasörler

Uygulama, indirdiği her EXE veya ZIP dosyasını yönetilen klasöre kurmadan önce SHA256 özetini doğrular. Güncelleme, özel yoldaki veya uygulama yanındaki kopyaları değiştirmez. Görünen sürüm değişmediyse etkin yolu kontrol edin. Yalnızca güvendiğiniz dosya ve klasörleri kullanın.

Uygulama güncellemeleri, araç indirmeleri ve günlük güncelleme denetimleri, **Ayarlar → Gelişmiş** bölümünde kayıtlı vekil sunucuyu kullanır. Vekil sunucu çalışmazsa uygulama hata verir ve doğrudan bağlanmaz.

## Özellikler

| Sayfa | İşlevler |
| --- | --- |
| İndir | Medya bilgilerini inceleyin, oynatma listelerini süzün ve öğe veya aralık seçin. Kurallarla ön ayarı ve hedef klasörü otomatik seçin. Uygulanan kuralı tek tıkla geri alın. Zaman çizelgesinde veya bölüm etiketleriyle klip aralığını belirleyin. MP4, WebM, MKV, MP3, AAC, FLAC, WAV, Opus veya M4A biçiminde kaydedin. Kaliteyi, bit hızını, eşzamanlı parça sayısını ve dosya adı şablonunu ayarlayın. İndirme hızını sınırlayın veya HTTP ya da SOCKS vekil sunucusu kullanın. Bölümleri, desteklenen altyazıları, üst verileri ve kapak görsellerini gömün. Açıklamayı kaydedin. SponsorBlock kategorilerine göre bölümleri işaretleyin veya çıkarın. Hızı ve kalan süreyi izleyin, indirmeyi iptal edin veya tamamlanan dosyaları Stüdyoda açın. Sık görülen hatalarda kısa bir açıklama ve çözüm önerisi görün. |
| Ön ayarlar ve akışlar | 1080p MP4, MP3 podcast veya altyazılı MKV için hazır ön ayarlardan birini seçin. Kendi ayarlarınızı da kaydedebilirsiniz. **Akış ve kodek seçimi** bölümünde video kodeğine ve ses diline göre filtreleyin. HDR bilgisini ve tahmini dosya boyutlarını karşılaştırıp görüntü ve ses akışlarını seçin. |
| İndirme arşivi | **Arşivdeki videoları atla** seçeneğini açtığınızda `yt-dlp`, indirdiği videoların kimliklerini bir metin dosyasına kaydeder ve dosyada kayıtlı videoları atlar (`--download-archive`). Ayarlar bölümünden dosyayı seçebilir ve kayıt sayısını görebilirsiniz. |
| Kuyruk | Bağlantıları topluca yapıştırın, sürükleyip bırakın veya metin dosyasından alın. Kuyrukta bekleyen veya indirilmekte olan bir bağlantıyı eklediğinizde uyarı alırsınız. Toplu içe aktarmada yinelenen bağlantılar otomatik olarak atlanır. Her öğenin hedef klasörünü, biçimini ve seçeneklerini görün. Bekleyen işleri tek tek duraklatıp sürdürün. İşleri sıralayın, iptal edin, yeniden deneyin veya temizleyin. Bekleyen ve başarısız olanlar dahil tamamlanmamış işlerin bağlantılarını yeniden içe aktarabileceğiniz bir `.txt` dosyasına kaydedin. Bağlantı sorunu, sunucu hatası veya "çok fazla istek" yüzünden başarısız olan indirmeler en çok 3 kez otomatik olarak yeniden denenir. |
| Arama | YouTube'da arayın ve sonuçları İndir, Kuyruk veya Oynatıcı sayfasına gönderin. |
| Takip | YouTube kanallarını (videolar, Shorts veya canlı yayınlar), oynatma listelerini ve desteklenen diğer sitelerdeki listeleri takip edin. Zaten yayımlanmış videolar indirilmez. Sonradan eklenenler için uygulamanın yalnızca haber vermesini, videoyu kuyruğa eklemesini veya indirmesini seçin. Videoyu, transkripti veya ikisini birden alabilirsiniz. Her takibin kendi ön ayarı, klasörü ve çerezleri vardır. |
| Transkriptler | Video, oynatma listesi ve kanalları ayrı bir kuyrukta sırayla arşivleyin. Dil önceliğini belirleyin ve gerekirse otomatik altyazıları kullanın. Videonun altyazısı yoksa transkripti konuşmadan oluşturun. Altyazı satırlarını ve zaman damgalarını TXT, Markdown veya her iki biçimde kaydedin. Oynatmak için zaman damgasına tıklayın. Klip seçmek için A ve B noktalarını işaretleyin. Metni hazır veya özel LLM istemleriyle kopyalayın ve arşivleri tek bir Markdown dosyasında birleştirin. |
| Stüdyo | Yerel dosyaları `ffprobe` ile inceleyin. Klipleri kırpın, GIF veya WebP animasyonları oluşturun ve tek kare kaydedin. Sesi çıkarın, ses seviyesini normalleştirin, altyazı ekleyin, konuşmadan SRT dosyası oluşturun veya klipleri istediğiniz sırayla birleştirin. Bölümleri kayıpsız ayırın (`-c copy`) ya da hedef dosya boyutuna ulaşmak için videoyu iki geçişli `libx264` veya NVENC/QSV/AMF ile sıkıştırın. |
| Oynatıcı | Uyumlu akışları HTML5 veya `ffplay` ile önizleyin. Oynatmayı transkriptte seçtiğiniz noktadan başlatın. DASH ses ve görüntü akışları ayrıysa `ffmpeg` her ikisini de seçilen zamandan itibaren birleştirip `ffplay` aracına iletir. Harici oynatmada uygulama yalnızca `Cookie`, `Referer` ve `User-Agent` HTTP başlıklarını `yt-dlp` çıktısından alır, doğrular ve komut kabuğu kullanmadan aktarır. Bağlantıyı doğrudan kuyruğa ekleyebilirsiniz. |
| Geçmiş | Başlığa, bağlantıya veya uzantıya göre arayın. Dosyaları açın, klasörde gösterin, oynatın veya Stüdyoya gönderin. Bağlantıları kopyalayın veya yeniden kuyruğa ekleyin. Dosyası artık yerinde olmayan kayıtlar işaretlenir. Kayıtları tek tek kaldırın, isterseniz dosyayı da Geri Dönüşüm Kutusu'na taşıyın. `Ctrl+K` ile son indirmelere ulaşın. Transkriptten klip keserken Stüdyo, indirme geçmişindeki eşleşen yerel dosyayı açar. |
| Günlükler | Canlı kayıtları metin, kaynak ve seviyeye göre süzün. Eski kayıtları görüntüleyin, otomatik kaydırmayı açın ve günlükleri kopyalayın. |

**Kuyruk ayarları** aynı anda 1–4 indirme çalıştırmanıza izin verir (varsayılan 2). Yerel saatle `HH:mm` veya `YYYY-MM-DD HH:mm` biçiminde başlangıç planlayın. Başlangıç saatine kadar uygulamayı açık tutun.

**Kuyruk tamamlandığında** menüsünden tek seferlik bir işlem seçin. **Çıktı klasörünü aç** seçeneğiyle kuyruk biter bitmez klasör açılır. **Uygulamadan çık** veya **Bilgisayarı uyku moduna al** seçeneğini işaretlerseniz 30 saniyelik geri sayım başlar. İptal etmek için `Esc` tuşuna basın veya yeni bir indirme başlatın.

**Transkript seçenekleri** arasında aralık sınırları, yeniden deneme, gecikme, dosya yazmadan deneme, yalnızca üst veri alma, yeniden işleme, kaldığı yerden sürdürme ve eksik biçimleri onarma bulunur. İş geçmişini inceleyebilir, dosyaları önizleyebilir, içeriklerinde arama yapabilir ve raporları, Markdown dizinini veya JSON/CSV kataloglarını açabilirsiniz.

**Takip**, uygulama açıkken (sistem tepsisindeyken de) yeni videolara 1, 3, 6, 12 veya 24 saatte bir bakar. Varsayılan 6 saattir. Bir seferde 20'den fazla yeni video çıkarsa bunlar yalnızca listelenir. Canlı yayınlar bittikten sonra yeni sayılır. Kuyrukta başlatmadığınız öğeler varsa veya boş disk alanı **Ayarlar → Genel** bölümündeki sınırın (varsayılan 10 GiB) altına düşerse otomatik indirme bekler. Sizin eklediğiniz indirmeler bu sınırdan etkilenmez. Kuyruk çalışırken uygulamayı kapatırsanız ve otomatik indirilen bir takibiniz varsa kuyruk, uygulama yeniden açılınca kaldığı yerden sürer. Alınamayan transkriptler, örneğin yeni videonun altyazısı henüz yoksa, 3 gün boyunca yeniden denenir.

**Konuşma tanıma**, [whisper.cpp](https://github.com/ggml-org/whisper.cpp) ile bilgisayarınızda çalışır ve hiçbir ses internete yüklenmez. **Ayarlar → Transkriptler** bölümünden bir model indirin: Yüksek doğruluk (547 MiB, varsayılan) veya Hızlı (181 MiB). Ardından **Altyazı yoksa konuşmadan oluştur** seçeneğini açın. Metin konuşulan dilde oluşturulur ve hatalar içerebilir. İşlemin süresi işlemcinize bağlıdır: 8 çekirdekli bir masaüstü bilgisayarda 3 dakikalık konuşma, Yüksek doğruluk modeliyle yaklaşık 1 dakika, Hızlı modelle 20 saniye sürdü. Takip edilen listelerde uygulama önce 24 saat altyazı bekler ve denemeyi 7 gün sürdürür.

**Masaüstü özellikleri** arasında sistem tepsisi denetimleri, isteğe bağlı tepsiye küçültme, isteğe bağlı olarak Windows ile tepside başlatma, Windows görev çubuğunda ilerleme ve tamamlanma bildirimleri bulunur. Varsayılan olarak uygulama indirme, transkript ve FFmpeg Stüdyosu işlemleri sırasında veya kuyruğun başlama saatini beklerken Windows’un uyku moduna geçmesini önler. Ekran yine de kapanabilir. Uygulama içinde `Ctrl+K` ile **Komut paleti** açılır.

Catppuccin Mocha veya Latte temasını ve vurgu rengini seçebilirsiniz. Erişim yetkiniz olan özel medya için tarayıcı profili veya Netscape biçiminde bir `cookies.txt` dosyası kullanabilirsiniz. Uygulama çerez kaynağı seçiminizi `settings.json` dosyasına kaydeder ve her açılışta geri yükler. Tarayıcı veritabanı kilitliyse uygulama yeniden deneme veya kaynak değiştirme seçeneklerini sunar. **Ayarlar → Genel** bölümünden taşınabilir ayarlarınızı bir JSON dosyasına yedekleyebilirsiniz.

### v3.7 ile gelen yenilikler

- **Konuşmadan transkript:** Altyazısı olmayan videoların transkriptini bilgisayarınızda, Stüdyoda da SRT dosyasını konuşmadan oluşturun.
- **İndirme geçmişi:** Dosyası yerinde olmayan kayıtları görün ve kayıtları tek tek kaldırın. İsterseniz dosyayı da kaldırın.
- **Takip listelerinin yedeği:** Taşınabilir yedekler artık takip ettiğiniz kanalları ve oynatma listelerini de içerir.
- **Disk alanı sınırı:** Diskte yer azaldığında otomatik indirmeler bekler.

### v3.6 ile gelen yenilikler

- **Takip:** Kanalları ve oynatma listelerini takip edin. Uygulama yeni videoları haber versin, kuyruğa eklesin veya indirsin.
- **Otomatik yeniden deneme:** Geçici bir nedenle başarısız olan indirmeler, kuyruğu bekletmeden yeniden denenir.
- **Uygulama sürümü bildirimi:** Yeni sürüm çıktığında üstte bir şerit haber verir.
- **Windows ile başlatma:** İsterseniz uygulama, oturum açtığınızda sistem tepsisinde açılır.

### v3.5 ile gelen yenilikler

#### FFmpeg Stüdyosu v2

Yerel bir dosyayı zaman çizelgesinde kırpın, GIF veya WebP animasyonu oluşturun ya da tek bir kareyi PNG veya JPG olarak kaydedin. Görüntüyü doğrudan Stüdyoda açabilirsiniz. Sesi çıkarırken isterseniz ses seviyesini iki geçişte EBU R128 standardına göre normalleştirin. Açılıp kapatılabilen bir altyazı parçası ekleyin (**Seçilebilir Altyazı**) veya altyazıyı görüntüye kalıcı olarak işleyin (**Videoya Göm**). En fazla 50 video klibini ya da ses dosyasını sürükleyip bırakın, oynatma sırasını belirleyin ve birleştirin.

#### Transkriptte zaman damgaları ve A/B noktalarıyla klip seçimi

Kaynak bağlantısı olan bir transkriptte zaman damgasına tıkladığınızda HTML5 oynatıcı seçtiğiniz ana gider. Harici oynatıcıda doğrudan açılan akışlar `ffplay -ss` ile o noktadan başlar. Klibin başlangıcını **A**, bitişini **B** ile işaretleyin. **Klibi indir** ile seçtiğiniz aralığı İndir sayfasına aktarın. **Stüdyoda kes** seçeneği, indirme geçmişinde eşleşen bir dosya bulursa onu açar. Bulamazsa dosyayı siz seçebilirsiniz.

#### Akıllı yönlendirme kuralları ve tek tıkla geri alma

**Ayarlar → Gelişmiş** bölümünde kuralları önceliğe göre sıralayın. Eşleşen ilk kural ön ayarı, hedef klasörü veya her ikisini belirler. Panodan veya Kuyruk sayfasından tek bir bağlantı eklediğinizde de siteye göre yönlendirme kuralları uygulanır. Kanal, başlık ve süreye göre eşleştirme için video bilgileri gerekir. Önceki seçeneklerinize dönmek için İndir sayfasında **Geri al** düğmesine tıklayın.

#### Uygulama genelinde komut paleti

`Ctrl+K` ile bir sayfaya geçin, Stüdyo araçlarını açın, hızlı işlem başlatın veya ön ayar uygulayın. Son indirmelerde ve yüklü transkriptlerde başlığa göre arama yapın. Bir indirmeyi seçtiğinizde dosya bilgisayarınızda varsa ve biçimi destekleniyorsa Stüdyoda açılır. Aksi hâlde bağlantısı İndir sayfasında açılır.

#### Taşınabilir JSON ayar yedeği

**Ayarlar → Genel → Taşınabilir yedek** bölümünden kayıtlı ayarlarınızı dışa aktarın. Çerezler, vekil sunucu kimlik bilgileri, özel araç yolları ve yerel klasörler yedeğe dahil edilmez. Yedek, takip ettiğiniz kanalları ve oynatma listelerini de içerir. Yeni ön ayarları, istem tariflerini ve kuralları eklemek için **İçe aktar ve birleştir** seçeneğini kullanın. **İçe aktar ve mevcut ayarları değiştir** seçeneği taşınabilir ayarlarınızı hemen yedektekilerle değiştirir. İki seçenek de yalnızca henüz takip etmediğiniz listeleri ekler. Bu bilgisayardaki ilk kontrolden önce yayımlanan videolar yeni sayılmaz. Her iki işlem de yerel ayarlarınızı korur ve kaydedilmemiş değişiklikleri siler. Yalnızca klasör belirleyen kurallar için bu bilgisayarda önceden kaydedilmiş bir hedef klasör gerekir.

## Veriler ve geçiş

`%APPDATA%\RPMsMediaTool` altında `settings.json` tercihleri, `app.db` kuyrukları ve geçmişi, `bin\` ise yönetilen araçları tutar. Medya ve transkriptler seçtiğiniz çıktı klasörlerine kaydedilir.

İlk açılışta v3, kullanıcı profilindeki `~/.mediafetch_settings.json` ve `~/.mediafetch_history.json` dosyalarını okur. Mevcut v3 ayarları önceliklidir. Geçmişin aktarıldığı SQLite'a kaydedilir. Geçmişi temizleyip uygulamayı yeniden açtığınızda eski kayıtlar geri gelmez. Özgün v2 dosyaları korunur.

İzole çalıştırmak için uygulamayı açmadan önce `RPMS_DATA_DIR` değişkenini boş bir klasöre ayarlayın. Bu durumda normal profilden içe aktarma atlanır. Geçiş testi için ayrıca `RPMS_LEGACY_HOME` değişkenini iki örnek dosyanın bulunduğu klasöre ayarlayın. İkinci değişken yalnızca `RPMS_DATA_DIR` ile birlikte geçerlidir. Çıktı klasörlerini ayrıca seçin.

## Mimari

- **Arayüz** — Svelte 5 Runes, TypeScript, Tailwind CSS v4 ve Vite. `src/lib/api` altında tip tanımlı Tauri komutları ile ilerleme, günlük ve transkript olaylarını ileten kanallar bulunur.
- **Arka uç** — Rust 2024, Tauri v2 ve Tokio. `src-tauri/src` altında araç yönetimi, yt-dlp argümanları, indirme ve transkript kuyrukları, oynatıcı ve sistem tepsisi bulunur. Windows Job Objects, iptal sırasında alt süreçleri birlikte sonlandırmayı sağlar.
- **Depolama** — `rusqlite` ile derlemeye dahil edilen SQLite, WAL modunda çalışır. Uygulama açılışta yarım kalan işleri kurtarır ve ayarları atomik olarak yazar.

## Kaynak koddan derleme

Windows x64, npm ile Node.js 20+ (26 üzerinde test edildi), rustup, C++ ile masaüstü geliştirme bileşenini içeren Visual Studio 2022 Build Tools, Windows SDK ve WebView2 gerekir. Node.js 20 kullanıyorsanız Vite için en az 20.19 gerekir. Vitest için Node.js 22.12+ (22.x), 24.x veya 26+ gerekir. CI, Node.js 24 kullanır. `rust-toolchain.toml`, `stable-x86_64-pc-windows-msvc` araç zincirini seçer. İlk derlemede bağımlılıkları ve paketleme araçlarını indirmek için internet bağlantısı gerekir.

```powershell
git clone https://github.com/RPM147/YT-DLP-Media-Tool.git
cd YT-DLP-Media-Tool
npm ci
npm run tauri dev
```

Kurulum paketini oluşturmadan önce geliştirme oturumunu durdurun. Geliştirme sürümü depo kökündeki araçları da bulabilir. Dağıtım sürümü yukarıdaki seçim sırasını izler.

```powershell
npm run tauri build
Get-FileHash -Algorithm SHA256 .\src-tauri\target\release\bundle\nsis\*-setup.exe
Get-FileHash -Algorithm SHA256 .\src-tauri\target\release\rpms-media-tool.exe
```

Kurulum paketi `src-tauri/target/release/bundle/nsis/` klasöründedir. Tauri ürün adındaki tipografik kesme işaretini koruyun. Düz kesme işareti NSIS kısayol makrolarında derleme hatasına neden olur. Tauri paketlenen EXE'ye paket türünü yazdığı için SHA256 özeti bağımsız EXE'den farklı olabilir.

### Doğrulama

[GitHub Actions iş akışları](.github/workflows/), `main` dalına gönderilen değişiklikler ve bu dala açılan çekme istekleri için Windows üzerinde CI kontrollerini çalıştırır. Uygulama sürümüyle eşleşen bir `v*` etiketi gönderildiğinde aşağıdaki kontroller çalışır, NSIS kurulum paketi oluşturulur ve SHA256 özetiyle birlikte GitHub Releases üzerinde yayımlanır.

```powershell
npm run check
npm run test
npm run build
cd src-tauri
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
```

İsteğe bağlı canlı testler internet bağlantısı kullanır. İlk komut yt-dlp ve Deno'yu geçici bir klasöre indirir. İkincisi yerel araçlarla medya testlerini çalıştırır.

```powershell
cargo test --lib live_github_install_verifies_and_probes_ytdlp_and_deno -- --ignored --nocapture
cargo test --test phase6_live_smoke -- --ignored --test-threads=1 --nocapture
```

## Geçiş durumu

Tüm fazlar tamamlandı. [Python v2.3 kaynak koduna](https://github.com/RPM147/YT-DLP-Media-Tool/tree/legacy-python-v2.3) `legacy-python-v2.3` etiketiyle erişebilirsiniz.

| Faz | Kapsam | Durum |
| --- | --- | --- |
| 0 | Python arşivi, MSVC araç zinciri ve uygulama iskeleti | Tamamlandı |
| 1 | Süreç yönetimi, araç keşfi ve kurulumu, depolama ve içe aktarma | Tamamlandı |
| 2 | yt-dlp entegrasyonu, üst veri, oynatma listeleri, arama ve çerezler | Tamamlandı |
| 3 | Kalıcı kuyruk, zamanlama, oynatma ve masaüstü entegrasyonu | Tamamlandı |
| 4 | Transkript motoru, iş kuyruğu, önizleme ve arama | Tamamlandı |
| 5 | Yedi Svelte sayfası, temalar ve İngilizce/Türkçe arayüz | Tamamlandı |
| 6 | Uçtan uca testler, hata yönetimi ve performans ölçümü | Tamamlandı |
| 7 | NSIS paketi, izole kurulum ve güncelleme testleri, eski dosyaların temizliği | Tamamlandı |
| 8 | Bağımlılık denetimi, masaüstü güvenliği, aramada bellek sınırları, arayüz düzeltmeleri ve v3.0.0 yayını | Tamamlandı |
| v3.1 | Gelişmiş indirme seçenekleri, kuyruk dışa aktarımı ve öğe bazında duraklatma, oynatıcıda HTTP başlıkları, kalıcı çerez kaynağı, güncelleme denetimi, Windows CI ve otomatik NSIS yayını | Tamamlandı |
| v3.2 | İndirme ön ayarları, akış seçimi, isteğe bağlı indirme arşivi, yinelenen bağlantıların denetimi, uyku modunu engelleme ve kuyruk sonunda tek seferlik işlemler | Tamamlandı |
| v3.3 | İsteğe bağlı pano izleme, altyazı seçimi ve yalnızca altyazı indirme, LLM için kopyalama, transkriptleri tek bir Markdown dosyasında birleştirme, kurulum dosyasını uygulama içinden indirip SHA256 doğrulamasından sonra çalıştırma | Tamamlandı |
| v3.4 | Görsel bölüm ve zaman çizelgesi kırpıcısı, FFmpeg Stüdyosu (kayıpsız bölüm bölücü ve iki geçişli yazılım / donanım kodlayıcılı hedef boyut sıkıştırıcısı), hazır ve özel LLM istem tarifleri, CI ve test güvenilirlik iyileştirmeleri | Tamamlandı |
| v3.5 | FFmpeg Stüdyosu v2, transkriptte zaman damgasından oynatma ve A/B noktalarıyla klip seçimi, geri alınabilen otomatik yönlendirme kuralları, komut paleti ve taşınabilir JSON ayar yedekleri | Tamamlandı |
| v3.6 | Kanal ve oynatma listesi takibi, başarısız indirmeleri otomatik yeniden deneme, uygulama sürümü bildirimi ve isteğe bağlı Windows ile başlatma | Tamamlandı |
| v3.7 | Konuşmadan transkript ve SRT dosyası, geçmiş kayıtlarını tek tek kaldırma, yedekte takip listeleri ve otomatik indirmeler için disk alanı sınırı | Tamamlandı |

## Katkılar ve lisans

Uygulama [yt-dlp](https://github.com/yt-dlp/yt-dlp), [FFmpeg](https://ffmpeg.org/), [Deno](https://deno.com/) ve [whisper.cpp](https://github.com/ggml-org/whisper.cpp) kullanır. Transkript arşivleme tasarımında Ali Yasin Özyüksel'in [yt-dlp-video-transcripts](https://github.com/aliyasinozyuksel/yt-dlp-video-transcripts) projesinden yararlanılmıştır.

Uygulama [MIT Lisansı](LICENSE) kapsamındadır. Harici araçlar kendi lisanslarına tabidir. Yalnızca yürürlükteki mevzuat ve platform koşulları kapsamında kullanım izniniz olan içerikleri indirin veya arşivleyin.
