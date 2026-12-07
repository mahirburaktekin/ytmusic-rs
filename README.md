# ytmusic-rs

Rust ve Slint ile yazılmış, az kaynak tüketen bir YouTube Music masaüstü istemcisi.

![Ana ekran](app/screenshots/home.png)

## Yapı

| Klasör | Ne yapar |
| --- | --- |
| `crates/core` | Ortak tipler (şarkı, albüm, sanatçı, liste), çalma sırası mantığı, iş parçacıkları arası mesajlar |
| `crates/api` | YouTube Music InnerTube istemcisi: ana sayfa, arama, albüm, sanatçı, liste, sözler, radyo, kitaplık, beğenme, tek tıkla Google girişi. Ses adresi öncelikle doğrudan InnerTube ile çözülür, gerekirse `yt-dlp` yedeğine düşer |
| `crates/player` | Ses motoru: parça parça indirirken çalma, sarma, ses normalizasyonu (loudness), önbellek ilerlemesi, önceden yükleme, ses dalgası (symphonia + rodio) |
| `app` | Slint arayüzü ("Beyaz Kart" tasarımı, Poppins), modüler oynatma denetleyicisi, küçük resim önbelleği |

Arayüz iş parçacığı hiç bloklanmaz. Ağ istekleri 4 işçi iş parçacığında, ses ayrı bir iş parçacığında, resim çözme de ayrı iş parçacıklarında çalışır. Hepsi birbirine kanallarla bağlıdır.

## Öne çıkan oynatma iyileştirmeleri

- **Hızlı başlangıç:** Ses bağlantıları doğrudan InnerTube üzerinden çözülür (gerekirse `yt-dlp` yedeği devreye girer) ve sonraki şarkının önceden yüklenmesi mevcut şarkı çalmaya başladıktan veya %25 önbelleğe alındıktan sonra başlar; böylece şarkı başlangıcı bant genişliği için yarışmaz.
- **Kesintisiz geçiş ve kurtarma:** Şarkı değiştirirken eski indirme anında iptal edilir, süresi dolmuş önbellek bağlantıları otomatik olarak bir kez yenilenir, ses seviyesi normalizasyonu (`loudness_db`) uygulanır ve ses/sessiz ayarları oturumlar arasında saklanır.
- **İlerleme ve önbellek:** Dalga formu çubuğu hem çalma konumunu hem de indirme/önbellek ilerlemesini gösterir.

## Gereksinimler

- Rust 1.85 veya üstü
- Yedek ses çözümü ve tarayıcı çerez aktarımı için PATH'te [`yt-dlp`](https://github.com/yt-dlp/yt-dlp)
- Linux'ta: `libasound2-dev`, `libxkbcommon-dev`, `libfontconfig1-dev`

## Çalıştırma

```sh
cargo run --release                     # gerçek YouTube Music
YTM_BACKEND=mock cargo run --release    # internetsiz, sahte verilerle
SLINT_BACKEND=winit-software cargo run  # OpenGL yoksa yazılım çizici
```

### Google hesabıyla giriş

Sağ üstteki ayarlar simgesine ya da profil resmine tıkla (veya giriş gerektiren Kitaplık sekmelerindeki **Google ile giriş yap** düğmesini kullan):

- **Google ile giriş yap (önerilen):** Tek tıkla ayrı bir tarayıcı penceresinde `music.youtube.com` oturum açma ekranını açar. Google hesabınla giriş yaptığında oturum otomatik olarak alınır, pencere kapanır ve kitaplığın yüklenir. İstersen işlem sürerken **İptal** ile pencereyi kapatabilirsin.
- **Tarayıcıdan aktar:** Firefox, Chrome, Edge ya da Brave'de açık olan `music.youtube.com` oturumunun çerezlerini `yt-dlp` ile okur.
- **Elle:** Tarayıcının geliştirici araçlarından `music.youtube.com` isteğinin `Cookie` başlığını kopyalayıp yapıştır.

Şifren hiçbir yere gitmez ve saklanmaz. Sadece oturum çerezi `%APPDATA%\ytmusic-rs\cookie.txt` dosyasında tutulur (Linux/macOS'ta `~/.config/ytmusic-rs/`). "Çıkış yap" bu dosyayı siler.

Koyu tema da aynı ayarlar penceresinden açılır. Pencerenin arka planı, çalan şarkının kapağındaki baskın rengin soluk bir tonuna yumuşak bir geçişle döner.

![Koyu tema](app/screenshots/home-dark.png)

### İsteğe bağlı ayarlar

- `YTM_COOKIE` ya da `~/.config/ytmusic-rs/cookie.txt`: Oturum açılmış bir `music.youtube.com` sekmesinin `Cookie` başlığı. Kitaplık, beğenme ve çalma listesi düzenleme bununla açılır.
- `YTM_LANG` ve `YTM_REGION`: Dil ve bölge (varsayılan `tr` / `TR`).
- `YTM_YT_DLP`: `yt-dlp` PATH'te değilse yolu.

## Test

```sh
cargo test --workspace
cargo test -p ytm-api --test live -- --ignored   # gerçek YouTube'a bağlanır
```

## Durum

- Özelliklerin tam listesi: [FEATURES.md](FEATURES.md)
- Tasarım kaynağı: [docs/design/beyaz-kart.dc.html](docs/design/beyaz-kart.dc.html)
- Sohbet özeti: [SOHBET_OZETI.md](SOHBET_OZETI.md)

## Not

Bu proje YouTube'un resmi olmayan iç API'sini kullanır. Bu, YouTube'un kullanım şartlarına aykırı sayılabilir. Kişisel kullanım içindir.
