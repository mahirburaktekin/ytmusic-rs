# ytmusic-rs

Rust ve Slint ile yazılmış, az kaynak tüketen bir YouTube Music masaüstü istemcisi.

![Ana ekran](app/screenshots/home.png)

## Yapı

| Klasör | Ne yapar |
| --- | --- |
| `crates/core` | Ortak tipler (şarkı, albüm, sanatçı, liste), çalma sırası mantığı, iş parçacıkları arası mesajlar |
| `crates/api` | YouTube Music InnerTube istemcisi: ana sayfa, arama, albüm, sanatçı, liste, sözler, radyo, kitaplık, beğenme. Ses adresi `yt-dlp` ile alınır |
| `crates/player` | Ses motoru: parça parça indirirken çalma, sarma, önceden yükleme, ses dalgası (symphonia + rodio) |
| `app` | Slint arayüzü ("Beyaz Kart" tasarımı, Poppins), oynatma denetleyicisi, küçük resim önbelleği |

Arayüz iş parçacığı hiç bloklanmaz. Ağ istekleri 3 işçi iş parçacığında, ses ayrı bir iş parçacığında, resim çözme de ayrı iş parçacıklarında çalışır. Hepsi birbirine kanallarla bağlıdır.

## Gereksinimler

- Rust 1.85 veya üstü
- Ses adreslerini almak için PATH'te [`yt-dlp`](https://github.com/yt-dlp/yt-dlp)
- Linux'ta: `libasound2-dev`, `libxkbcommon-dev`, `libfontconfig1-dev`

## Çalıştırma

```sh
cargo run --release                     # gerçek YouTube Music
YTM_BACKEND=mock cargo run --release    # internetsiz, sahte verilerle
SLINT_BACKEND=winit-software cargo run  # OpenGL yoksa yazılım çizici
```

### İsteğe bağlı ayarlar

- `YTM_COOKIE` ya da `~/.config/ytmusic-rs/cookie.txt`: Oturum açılmış bir music.youtube.com sekmesinin `Cookie` başlığı. Kitaplık, beğenme ve çalma listesi düzenleme bununla açılır.
- `YTM_LANG` ve `YTM_REGION`: Dil ve bölge (varsayılan `tr` / `TR`).
- `YTM_YT_DLP`: `yt-dlp` PATH'te değilse yolu.

## Test

```sh
cargo test --workspace
cargo test -p ytm-api --test live -- --ignored   # gerçek YouTube'a bağlanır
```

## Durum

- Birim testleri geçiyor:
  - core: 6
  - api: 34 (kayıtlı örnek yanıtlarla)
  - player: 26
  - app: 2
- Arayüz, sahte verilerle sanal ekranda çalıştırıldı ve tasarımla karşılaştırıldı (yukarıdaki görüntü).
- Gerçek YouTube Music'e karşı canlı test henüz yapılmadı. Geliştirme ortamı music.youtube.com'a erişemiyor.
- Özelliklerin tam listesi: [FEATURES.md](FEATURES.md)
- Tasarım kaynağı: [docs/design/beyaz-kart.dc.html](docs/design/beyaz-kart.dc.html)
- Sohbet özeti: [SOHBET_OZETI.md](SOHBET_OZETI.md)

## Not

Bu proje YouTube'un resmi olmayan iç API'sini kullanır. Bu, YouTube'un kullanım şartlarına aykırı sayılabilir. Kişisel kullanım içindir.
