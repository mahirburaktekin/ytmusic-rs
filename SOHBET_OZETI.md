# ytmusic-rs: sohbet özeti ve şu ana kadar yapılanlar

_Tarih: 6 Aralık 2026_

## Hedef

YouTube Music'i Rust ile masaüstü uygulaması olarak yeniden yazmak. Hedefler: modern, cam (blur) efektli bir arayüz, çok az sistem kaynağı kullanımı ve çok hızlı, akıcı bir deneyim. Arayüz kütüphanesi olarak **Slint** seçildi.

## Sohbetin özeti

1. **İlk istek:** Kod yazmadan önce arayüz çalışması istendi: modern, renk geçişli ve bulanık cam efektli bir masaüstü arayüzü.
2. **İlk tasarımlar:** Bir tasarım tuvalinde 3 görsel yön hazırlandı:
   - 1 · Aurora Cam (koyu)
   - 2 · Dinamik Kapak Rengi (arka plan, çalan şarkının kapağına göre değişiyor)
   - 3 · Pastel Buz (açık)
3. **Geri bildirim:** "Renkler çok patlak." Üç tasarımın da renkleri soluk ve sakin tonlara çekildi.
4. **Referans:** Kullanıcı bir Dribbble konseptini paylaştı (https://dribbble.com/shots/23394359-Music-Web-App-Concept). Tuvale **4 · Beyaz Kart** adıyla en başa eklendi.
5. **İnce ayar:** "Cam kenar çubuğu küçük ve kısa kalmış, font Poppins olsun, birebir aynısı olsun." Bunun üzerine:
   - Kenar çubuğu tam boy ve daha geniş yapıldı.
   - Font Poppins yapıldı.
   - Referansın paleti kullanıldı: turuncu `#be5c2b`, sarı `#f8f77a`, koyu `#242424`, açık `#f3f3f3`.
   - Gerçek sanatçı fotoğrafları, isimleri ve albüm kapakları telif nedeniyle kullanılmadı. Yerlerine soyut renk geçişleri ve uydurma isimler kondu.
6. **Karar:** **4 · Beyaz Kart** tasarımı kullanılacak.
7. **Kod isteği:** YouTube Music'in bütün özelliklerinin listelenmesi ve uygulamanın Rust + Slint ile yazılması istendi. 3 alt ajan kullanma izni verildi.
8. **Durdurma:** Kullanıcı "her şeyi durdur" dedi. Alt ajanlar hiç başlatılmadı. Bu özet ve o ana kadarki iskelet bu repoya eklendi.

Tasarım tuvali (özel): https://claude.ai/artifact/T9QkthiDmVxQQSQpJHWn5o

### Seçilen tasarımın (4 · Beyaz Kart) parçaları

- **Kenar çubuğu:** Solda koyu, yarı saydam cam. Kitaplık bölümünde Göz at, Şarkılar, Albümler, Sanatçılar ve Radyo var. Müziğim bölümünde Son çalınanlar, Favori şarkılar ve Yerel dosyalar var.
- **Üst çubuk:** Büyük beyaz içerik kartının içinde. Solda konum yolu, ortada arama ve sekmeler (Yeni çıkanlar, Akış, Karışık çal), sağda ayarlar, bildirim ve profil.
- **Liste afişi:** Turuncu, büyük ve yuvarlak köşeli.
- **İçerik bölümleri:** Yuvarlak avatarlı popüler sanatçılar satırı ve "Son çalınanlar" listesi.
- **Şu an çalıyor:** Sağda gri bir panel, içinde kapak ve sıradaki şarkılar.
- **Oynatıcı:** Altta yüzen koyu cam bir çubuk, sarı çal/durdur tuşu ve ses dalgası çizimiyle.

## Teknik kararlar (taslak)

- **Arayüz:** Slint. Slint panel arkasını gerçek zamanlı bulanıklaştırmayı desteklemiyor. Cam görünümü, önceden bulanıklaştırılmış bir arka plan ve yarı saydam renklerle taklit edilecek.
- **Ses:** rodio ve symphonia. YouTube'dan m4a/AAC akışı alınacak. Ağdan inen veri, büyüyen bir tampondan okunacak. Böylece indirme sürerken çalma başlayabilecek ve ileri-geri sarılabilecek.
- **YouTube Music verisi:** YouTube Music'in resmi olmayan iç API'si (InnerTube) kullanılacak: arama, ana sayfa, albüm, sanatçı, çalma listesi, sözler ve radyo. Çalınabilir ses adresi harici `yt-dlp` aracıyla alınacak.
- **Kullanım şartları riski:** Resmi olmayan API kullanmak YouTube'un kullanım şartlarına aykırı sayılabilir. Bu konu netleştirilmeli.
- **Yapı:** Arayüz hiç bloklanmayacak. Arayüz, API işçisi ve ses iş parçacığı birbirleriyle kanallar üzerinden mesajlaşacak.

## Repodaki dosyalar (yarım kalan iskelet)

```
Cargo.toml              Workspace ve release profili (LTO, strip, panic=abort)
crates/core/            Ortak tipler (yazıldı, henüz derlenmiyor, aşağıya bak)
  src/model.rs          Track, Album, Artist, Playlist, Shelf, HomeFeed, SearchResults, Lyrics, StreamInfo...
  src/msg.rs            Request/Response (API işçisi), PlayerCommand/PlayerEvent (ses)
  src/queue.rs          Çalma sırası: karıştırma, tekrar, sıradakine ekle, taşıma ve testleri
crates/api/             Boş yer tutucu (InnerTube istemcisi buraya gelecek)
crates/player/          Boş yer tutucu (ses motoru buraya gelecek)
app/                    Boş yer tutucu (Slint arayüzü buraya gelecek)
```

**Bilinen durum:** `cargo test -p ytm-core` son çalıştırmada bir derleme hatası (E0277) verdi. `msg.rs` içindeki bir `derive` büyük olasılıkla `Eq`/`Serialize` uyumsuzluğundan kaynaklanıyor (örneğin `f32` alanı olan bir tip `Eq` türetemez). İş durdurulduğu için düzeltilmedi.

## Yapılmayanlar / sıradaki adımlar

1. `ytm-core` derleme hatasını düzeltmek.
2. YouTube Music özellik listesini (`FEATURES.md`) çıkarmak.
3. `crates/api`: InnerTube istemcisini yazmak (arama, ana sayfa, albüm, sanatçı, çalma listesi, sözler, radyo, giriş yapılmış kitaplık işlemleri) ve test verileriyle testlerini eklemek.
4. `crates/player`: Ses motorunu yazmak (akış, sarma, ses seviyesi, önceden yükleme, ses dalgası verisi).
5. `app`: Beyaz Kart tasarımını Slint ile kurmak ve küçük resim önbelleğini eklemek.
6. Parçaları birbirine bağlamak, derlemek ve bellek ile işlemci kullanımını ölçmek.
