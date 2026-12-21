<div align="center">

<img src="app/assets/icon.png" alt="ytmusic-rs logo" width="84" height="84" />

# ytmusic-rs

**%100 Saf Rust + Slint GPU ile yazılmış, ultra hafif ve yüksek akıcılıklı YouTube Music masaüstü istemcisi.**

[![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Slint](https://img.shields.io/badge/UI-Slint%201.19%20OpenGL-2379F4?style=flat-square)](https://slint.dev/)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-555555?style=flat-square)](#kurulum--çalıştırma)
[![License: MIT](https://img.shields.io/badge/Lisans-MIT-2ea44f?style=flat-square)](Cargo.toml)

Electron yok. Chromium yok. WebView2 yok. Boşta **~50 MB RAM** ile 144Hz akıcılığında müzik deneyimi.

[Özellikler](#-özellikler-özeti) · [Kurulum](#-kurulum--çalıştırma) · [Kısayollar](#️-klavye-kısayolları) · [Mimari](#️-mimari) · [Yapılandırma](#️-ortam-değişkenleri--yapılandırma) · [Tam Özellik Listesi](FEATURES.md)

</div>

---

## ✨ Neden `ytmusic-rs`?

- **🪶 ~50 MB RAM — Sıfır Tarayıcı Yükü:** Electron, Chromium veya WebView2 yerine tamamen saf Rust ses motoru (`symphonia` + `rodio`) ve Slint OpenGL GPU çizicisiyle çalışır. Arayüz iş parçacığı hiçbir zaman bloklanmaz.
- **🎨 144Hz Obsidian Studio & Warm Paper Arayüz:** Koyu (*Obsidian Studio*) ve açık (*Warm Paper*) tema seçenekleriyle gelir. Çalan şarkının albüm kapağındaki baskın renge göre imza rengi ve arka plan ambiyansı yumuşak geçişle dinamik olarak uyarlanır.
- **⚡ Hızlı Akış & Akıllı Ön-Yükleme:** **Hover-to-Prefetch** (imleç şarkının üzerindeyken bağlantıyı önceden çözme), **2'li sıcak `yt-dlp` işçi havuzu** ve **8 işçili + disk önbellekli kapak yükleme** ile bekleme sürelerini en aza indirir.
- **🔐 Engelsiz "Google ile Giriş Yap":** 2 aşamalı sıfır algılamalı tarayıcı oturumuyla tek tıkla güvenli giriş ve arka planda **otomatik çerez yenileme**. Parolanız hiçbir zaman uygulama tarafından görülmez veya saklanmaz.
- **🎚️ Stüdyo Düzeyinde Ses & Masaüstü Entegrasyonu:** **15-bant Biquad DSP Ekolayzer** (hazır profiller + tek tıkla sıfırlama), **Crossfade**, gerçek **Ses Kalitesi** seçimi, **Loudness normalizasyonu**, **Windows SMTC** (medya tuşları ve ses kartı), **Sistem Tepsisi**, **Çevrimdışı `.m4a` indirme & Yerel Dosyalar**, **Tam Ekran Karaoke / Odak Modu (`F11`)**, **Yerel Dinleme İstatistikleri**, **Uyku Zamanlayıcısı**, **Canlı Uygulama İçi Günlük (Log)** ve **Otomatik Güncelleme** kontrolü.

<table>
  <tr>
    <td><img src="app/screenshots/home-dark.png" alt="Obsidian Studio (Koyu Tema)" /></td>
    <td><img src="app/screenshots/home.png" alt="Warm Paper (Açık Tema)" /></td>
  </tr>
  <tr>
    <td align="center"><em>Obsidian Studio — Dinamik kapak ambiyansı</em></td>
    <td align="center"><em>Warm Paper — Ferah açık tema</em></td>
  </tr>
</table>

---

## 🎯 Özellikler Özeti

| Alan | Öne Çıkanlar |
| --- | --- |
| **Keşif & Arama** | Ana sayfa akışı, ruh hali/tür çipleri, sonsuz kaydırma, ülkeye göre Keşfet listeleri (`Global`, `TR`, `US`, `GB`, `DE`), anlık arama önerileri, kategorize filtreler ve yerel arama geçmişi |
| **Ses Motoru & DSP** | **15-bant Biquad DSP Ekolayzer** (profiller + sıfırlama), **Crossfade** (2s–8s), gerçek ses kalitesi seçimi (Düşük / Normal / Yüksek), Loudness normalizasyonu, dalga formu ve önbellek ilerleme çubuğu |
| **Odak Modu & Sözler** | **`F11` Tam Ekran Karaoke / Odak Modu**, zaman senkronlu şarkı sözleri (otomatik kaydırma & tıklayıp sarma), açılır sağ panelde Sıra / Sözler / İlgili sekmeleri |
| **Kitaplık & Çevrimdışı** | Beğenilen şarkılar, geçmiş, çalma listesi oluşturma/düzenleme/silme, tek tıkla **`.m4a` çevrimdışı indirme** ve **Yerel Dosyalar** (`mp3`, `m4a`, `flac`, `wav`, `ogg`, `opus`) |
| **Masaüstü & Verimlilik** | **Windows SMTC** medya tuşları ve sistem ses kartı, **Sistem Tepsisi** (arka planda çalma), **Yerel Dinleme İstatistikleri**, **Uyku Zamanlayıcısı**, **Canlı Uygulama İçi Günlük (Log)**, klavye kısayolları rehberi (`?`) ve GitHub Releases **Otomatik Güncelleme** denetleyici |

Tüm özelliklerin ayrıntılı durum listesi için [FEATURES.md](FEATURES.md) dosyasına göz atabilirsiniz.

---

## 🚀 Kurulum & Çalıştırma

### Windows (Hazır Sürüm)

1. [GitHub Releases](https://github.com/mahirburaktekin/ytmusic-rs/releases) sayfasından en güncel Windows paketini (`.zip`) indirin.
2. Arşivi bir klasöre çıkarın ve `ytmusic-rs.exe` dosyasını çalıştırın.
3. Yedek akış çözümü ve çevrimdışı `.m4a` indirme özellikleri için [`yt-dlp`](https://github.com/yt-dlp/yt-dlp) uygulamasının `PATH` üzerinde bulunması önerilir (veya `YTM_YT_DLP` ile yolunu belirtebilirsiniz).

### Kaynak Koddan Derleme (Windows / Linux / macOS)

**Gereksinimler:**
- **Rust 1.85** veya üstü
- İsteğe bağlı (yedek ses çözümü ve `.m4a` indirme için): `PATH` üzerinde [`yt-dlp`](https://github.com/yt-dlp/yt-dlp)
- **Linux** sistem bağımlılıkları:
  ```sh
  sudo apt-get install libasound2-dev libxkbcommon-dev libfontconfig1-dev
  ```

**Derleme ve çalıştırma:**

```sh
git clone https://github.com/mahirburaktekin/ytmusic-rs.git
cd ytmusic-rs
cargo run --release
```

Diğer çalışma modları:

```sh
# İnternet bağlantısı olmadan örnek verilerle test etmek için:
YTM_BACKEND=mock cargo run --release

# OpenGL desteği olmayan ortamlarda yazılım çizicisiyle çalıştırmak için:
SLINT_BACKEND=winit-software cargo run --release
```

### Ses akışını sınama

Oynatıcı, boyutu bilinen 6 MiB ve altındaki parçaları tek HTTP isteğiyle almaya başlar.
İlk ses verileri gelir gelmez çözümleme başlar. İleri sarma veya kesinti yeni istek gerektirebilir.
Bir bağlantı reddedilirse uygulama aynı parça için bir kez yeni adres ister.
Üç parça art arda başarısız olursa otomatik geçiş durur.

İki örnek parçayı oturum açmadan ve hoparlöre ses vermeden baştan sona sınamak için şu komutu çalıştırın.

```sh
cargo test --release -p ytmusic-rs --test live_playback -- --ignored --nocapture
```

Test internet kullanır. Çıktıda adresin alınma süresi, ilk pozisyon ilerlemesi ve hızlandırılmış
çözümlemenin bitişi yer alır. Ses kartı ve arayüz gecikmesi bu ölçüme dahil değildir.

### Google Hesabıyla Giriş

Ayarlar penceresinden veya Kitaplık ekranındaki **Google ile giriş yap** düğmesinden oturum açabilirsiniz:

1. **Google ile giriş yap (Önerilen):** 2 aşamalı sıfır algılamalı izole tarayıcı penceresinde `music.youtube.com` oturum ekranı açılır. Giriş tamamlandığında oturum çerezi otomatik olarak alınır, pencere kapanır ve çerezler arka planda otomatik yenilenir.
2. **Elle çerez yapıştırma:** İsterseniz tarayıcı geliştirici araçlarından aldığınız `Cookie` başlığını doğrudan Ayarlar üzerinden girebilirsiniz.

> [!NOTE]
> Şifreniz hiçbir yere gönderilmez ve kaydedilmez. Yalnızca oturum çerezi yerel yapılandırma dizininizde (`cookie.txt`) saklanır; **Çıkış yap** dediğinizde dosya silinir.

---

## ⌨️ Klavye Kısayolları

Uygulama içindeyken `?` tuşuna basarak kısayol rehberini istediğiniz zaman açabilirsiniz.

| Kısayol | İşlev |
| --- | --- |
| `Space` | Çal / Duraklat |
| `←` / `→` | 5 saniye geri / ileri sar |
| `Ctrl` + `←` / `→` | Önceki / Sonraki şarkı |
| `↑` / `↓` | Sesi %5 artır / azalt |
| `M` | Sesi kapat / aç (Sessiz) |
| `L` | Çalan şarkıyı beğen / beğeniyi kaldır |
| `Ctrl` + `K` *(veya `Ctrl` + `F`)* | Arama çubuğuna odaklan |
| `Alt` + `←` | Önceki sayfaya dön |
| `F11` | Tam Ekran Karaoke / Odak Modu aç/kapat |
| `?` | Klavye kısayolları penceresini aç/kapat |
| `Esc` | Açık pencereyi / Odak Modunu kapat |

---

## 🏗️ Mimari

Proje dört ayrı Cargo crate'inden oluşan modüler bir çalışma alanı olarak tasarlanmıştır:

| Crate | Klasör | Sorumluluk |
| --- | --- | --- |
| **`ytm-core`** | `crates/core` | Ortak veri modelleri (şarkı, albüm, sanatçı, çalma listesi, sözler), çalma sırası mantığı ve iş parçacıkları arası mesaj protokolü |
| **`ytm-api`** | `crates/api` | YouTube Music InnerTube istemcisi (ana sayfa, keşfet, arama, kitaplık, sözler, radyo, beğenme), 2 aşamalı sıfır algılamalı Google oturum açma ve 2'li sıcak `yt-dlp` yedek akış çözücü havuzu |
| **`ytm-player`** | `crates/player` | Saf Rust ses motoru (`symphonia` + `rodio`): akış sırasında önbellekleme, sarma, Crossfade, 15-bant Biquad DSP Ekolayzer, Loudness normalizasyonu ve dalga formu üretimi |
| **`ytmusic-rs`** | `app` | Slint GPU arayüzü (Obsidian Studio & Warm Paper, Odak Modu), modüler oynatma/gezinme denetleyicisi, 8 işçili disk önbellekli kapak yöneticisi, yerel dosyalar, `.m4a` indirici, dinleme istatistikleri, Windows SMTC ve sistem tepsisi |

Arayüz iş parçacığı yalnızca çizim ve kullanıcı etkileşimleriyle ilgilenir; ağ istekleri, kapak çözme, ses kod çözme ve ön-yükleme görevleri bağımsız işçi iş parçacıklarında kanallar üzerinden asenkron çalışır.

---

## ⚙️ Ortam Değişkenleri & Yapılandırma

Tüm kullanıcı tercihleri, çalma oturumu, yerel dinleme istatistikleri (`stats.json`) ve oturum çerezi (`cookie.txt`) aşağıdaki dizinde saklanır:

- **Windows:** `%APPDATA%\ytmusic-rs`
- **Linux / macOS:** `~/.config/ytmusic-rs`

| Değişken | Varsayılan | Açıklama |
| --- | --- | --- |
| `YTM_COOKIE` | *(yok)* | `music.youtube.com` ham `Cookie` başlığı (`cookie.txt` dosyasını geçersiz kılar) |
| `YTM_LANG` | `tr` | InnerTube arayüz ve içerik dili |
| `YTM_REGION` | `TR` | İçerik ve Keşfet listeleri için bölge kodu |
| `YTM_DEBUG` | *(kapalı)* | `1` olarak ayarlandığında ayrıntılı hata ayıklama günlüklerini etkinleştirir |
| `YTM_YT_DLP` | `yt-dlp` | `yt-dlp` ikili dosyası `PATH` içinde değilse özel dosya yolu |
| `YTM_BACKEND` | `real` | `mock` olarak ayarlandığında internetsiz sahte veri moduyla çalışır |
| `SLINT_BACKEND` | *(otomatik)* | `winit-software` ile OpenGL yerine yazılım çizicisine geçilebilir |

---

## 🧪 Testler

```sh
# Birim ve ayrıştırıcı testleri (çevrimdışı)
cargo test --workspace

# Gerçek YouTube Music uç noktalarıyla canlı entegrasyon testleri
cargo test -p ytm-api --test live -- --ignored
```

---

## 📄 Lisans & Yasal Not

Bu proje [MIT Lisansı](Cargo.toml) altında açık kaynak olarak sunulmaktadır.

`ytmusic-rs`, YouTube Music'in resmi olmayan iç (InnerTube) API'sini kullanır ve Google veya YouTube ile herhangi bir bağlantısı yoktur. Kişisel kullanım amaçlıdır.
