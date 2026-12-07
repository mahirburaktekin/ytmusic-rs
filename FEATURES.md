# YouTube Music Özellik Listesi

Bu belge, YouTube Music masaüstü deneyiminin sunduğu özellikleri ve `ytmusic-rs` içerisindeki güncel durumlarını takip eder.

Durum işaretleri:
- `[x]`: Tamamlandı
- `[~]`: Kısmen tamamlandı
- `[ ]`: Planlanıyor

*(Giriş)* ibaresi bulunan özellikler Google hesabıyla oturum açmayı gerektirir.

---

## 1. Keşif ve Ana Sayfa
- [x] Ana sayfa akışı: hızlı seçimler, senin için karışımlar, önerilen albümler, yeniden dinle
- [x] Ruh hali / tür çipleri (Enerji, Rahatla, Odak, Antrenman, Yolculuk, Parti, Uyku...)
- [x] Sonsuz kaydırma (devam token'ları) — ana sayfa, arama, çalma listeleri ve beğenilen şarkılarda aktif
- [x] Keşfet sayfası: yeni çıkanlar, listeler (charts), ruh halleri ve türler
- [x] Ülkeye göre listeler: en iyi şarkılar, en iyi videolar, trendler, en iyi sanatçılar (`Global`, `TR`, `US`, `GB`, `DE` seçici ve `YTM_REGION`)
- [x] Ruh hali / tür kategorisine göre çalma listeleri
- [x] Kişisel karışımlar: Senin Karışımın, Keşif Karışımı, Yeni Çıkanlar Karışımı *(Giriş)*

## 2. Arama
- [x] Anlık arama önerileri
- [x] Birleşik sonuçlar: en iyi sonuç, şarkılar, videolar, albümler, sanatçılar, çalma listeleri
- [x] Filtreler: Şarkılar, Videolar, Albümler, Sanatçılar, Çalma listeleri, Topluluk listeleri, Podcast'ler
- [x] Sonuçlarda daha fazlasını yükleme
- [x] Arama geçmişi (yerel, oturumlar arası kalıcı)

## 3. Sayfalar
- [x] Albüm sayfası: kapak, yıl, tür (albüm/single/EP), şarkı listesi, süre, tümünü çal, karıştır, kitaplığa kaydet
- [x] Sanatçı sayfası: popüler şarkılar, albümler, single'lar, videolar, benzer sanatçılar, karıştır, radyo, abone ol
- [x] Çalma listesi sayfası: açıklama, yazar, şarkı sayısı ve süre, sayfalı yükleme, sahip olunan listeyi yeniden adlandırma ve silme, kitaplığa kaydetme
- [ ] Podcast ve bölüm sayfaları

## 4. Çalma ve Ses Motoru
- [x] Çal / duraklat, önceki / sonraki, ileri-geri sarma
- [x] Ses seviyesi, sessiz, karıştırma (shuffle), tekrar modları (kapalı, tümü, tek şarkı) ve oturumlar arası kalıcı çalma oturumu
- [x] Sıra yönetimi: sıradakine ekle, sıranın sonuna ekle, sıradakine taşı, tek tıkla yukarı/aşağı yeniden sıralama, sıradan çıkar, sırayı temizle
- [x] Radyo başlatma: şarkıdan, albümden, sanatçıdan, çalma listesinden
- [x] Otomatik çalma: sıra bitince benzer şarkılarla devam (ayarlardan açılıp kapatılabilir)
- [x] Akıllı ön-yükleme (Hover-to-Prefetch + sonraki parça ön-yükleme) ve 2'li sıcak `yt-dlp` işçi havuzu
- [x] Crossfade (geçiş yumuşatma: kapalı / 2s–8s)
- [x] Ses normalizasyonu (Loudness, ayarlardan açılıp kapatılabilir)
- [x] Gerçek ses kalitesi seçimi (Düşük / Normal / Yüksek)
- [x] **15-Bant Biquad DSP Ekolayzer** (hazır profiller, 15 etkileşimli bant sürgüsü ve tek tıkla sıfırlama)
- [x] Uyku zamanlayıcısı (15 / 30 / 45 / 60 dk veya şarkı sonu, alt çubukta canlı geri sayım rozeti)
- [x] Ses dalgası / ilerleme çubuğu (önbellek ilerlemesiyle birlikte)
- [ ] Şarkı ↔ video geçişi (desteklenen şarkılarda)

## 5. Şu An Çalıyor ve Odak Modu
- [x] Kapak, tıklanabilir başlık/sanatçı, albüm bilgisi ve kapak rengine göre dinamik ambiyans
- [x] Açılır sağ panelde Sıradaki sekmesi (sıra temizleme, sağ tık menüsü ve tek tıkla yukarı/aşağı taşıma)
- [x] Şarkı sözleri (düz metin; destekleniyorsa zaman senkronlu, otomatik kaydırma, tıklayıp sarma ve kaynak bilgisi)
- [x] İlgili sekmesi: benzer şarkılar, sanatçılar, listeler
- [x] Alt çubuk ve sağ panelde `⋮` menüsü, simgeli bağlam menüsü, sağ tık menüsü ve "Meraklısı için istatistikler"
- [x] **Tam Ekran Karaoke / Odak Modu (`F11`)**: albüm kapağı tonlu atmosferik arka plan, büyük kapak, oynatma kontrolleri ve senkronize şarkı sözleri

## 6. Kitaplık *(Giriş)*
- [~] Çalma listeleri, şarkılar, albümler, sanatçılar (abonelikler ayrı bir görünüm değil)
- [x] Beğenilen şarkılar
- [x] Geçmiş (son çalınanlar)
- [x] Kitaplığa ekle / kitaplıktan çıkar (çalma listeleri ve albümler)
- [ ] Buluta yüklenen müzikler (kullanıcının YouTube Music'e yüklediği dosyalar)

## 7. Etkileşim *(Giriş)*
- [x] Beğen / beğenme / beğeniyi kaldır
- [x] Çalma listesi oluşturma, yeniden adlandırma, silme; şarkı ekleme ve çıkarma
- [x] Sanatçıya abone olma / abonelikten çıkma
- [x] Paylaş (bağlantıyı kopyala)

## 8. Hesap, İstatistikler ve Ayarlar
- [x] **Engelsiz Google ile giriş yap** (2 aşamalı sıfır algılamalı izole tarayıcı oturumu + otomatik çerez yenileme; isteğe bağlı elle çerez girişi)
- [x] Hesap bilgisi ve profil fotoğrafı
- [x] **Obsidian Studio (Koyu)** & **Warm Paper (Açık)** 144Hz dinamik temalar
- [x] **Yerel Dinleme İstatistikleri (Wrapped)**: toplam dinleme süresi, çalma sayısı, en çok dinlenen şarkılar ve sanatçılar (`stats.json`)
- [~] Dil ve bölge (Keşfet listelerinde ülke seçici; genel dil/bölge `YTM_LANG` / `YTM_REGION` ortam değişkenleriyle)
- [~] Gizlilik: arama geçmişini duraklatma / temizleme ve akış önbelleğini temizleme
- [x] Ses kalitesi, normalizasyon, crossfade, 15-bant ekolayzer, uyku zamanlayıcısı ve otomatik çalma ayarları
- [x] **Canlı Uygulama İçi Günlük (Log) Görüntüleyici** (Ayarlar içinden anlık olay ve hata takibi)
- [x] Otomatik güncelleme denetleyici (GitHub Releases, Hakkında sekmesinde)

## 9. Masaüstüne Özel Özellikler
- [x] **Windows SMTC** (sistem medya tuşları, kilit ekranı ve ses kartı kontrolleri)
- [x] **Sistem Tepsisi** simgesi, pencereyi kapatınca tepsiye küçültme ve arka planda kesintisiz çalma
- [x] **Klavye kısayolları ve yerleşik Kısayol Rehberi (`?`)** (`Space`, `←/→`, `Ctrl+←/→`, `↑/↓`, `M`, `L`, `Ctrl+K`, `Alt+←`, `F11`, `?`, `Esc`)
- [x] **Yerel Dosyalar** tarama ve çalma (`Müziğim → Yerel dosyalar`: `mp3`, `m4a`, `flac`, `wav`, `ogg`, `opus`)
- [x] **Çevrimdışı İndirme** (`.m4a` formatında yerel klasöre indirme)
- [ ] Mini oynatıcı
- [ ] Discord Rich Presence / Last.fm scrobble

---

## Performans ve Mimari Hedefleri
- Boşta **~50 MB** RAM kullanımı ve yaklaşık %0 CPU (Electron / Chromium / WebView2 yok)
- Çalma sırasında %1–2 CPU
- 300 ms'nin altında açılış süresi
- 144Hz akıcılığında, hiç bloklanmayan Slint OpenGL arayüz iş parçacığı (ağ, ses kod çözme ve kapak işleme ayrı iş parçacıklarında)
- 8 işçili + disk önbellekli kapak yükleme ve LRU bellek önbelleği
