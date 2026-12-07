# YouTube Music özellik listesi

Bu liste, YouTube Music'in (web ve masaüstü kullanımı) sunduğu özelliklerin ve ytmusic-rs'teki durumlarının kaydıdır.

Durum işaretleri:
- `[x]`: yapıldı
- `[~]`: kısmen yapıldı
- `[ ]`: henüz yapılmadı

"Giriş" yazan özellikler bir Google hesabıyla oturum açmayı gerektirir.

## 1. Keşif ve ana sayfa
- [x] Ana sayfa akışı: hızlı seçimler, senin için karışımlar, önerilen albümler, yeniden dinle
- [x] Ruh hali / tür çipleri (Enerji, Rahatla, Odak, Antrenman, Yolculuk, Parti, Uyku...)
- [x] Sonsuz kaydırma (devam token'ları) — ana sayfa, arama, çalma listeleri ve beğenilen şarkılarda aktif
- [x] Keşfet sayfası: yeni çıkanlar, listeler (charts), ruh halleri ve türler
- [x] Ülkeye göre listeler: en iyi şarkılar, en iyi videolar, trendler, en iyi sanatçılar (`Global`, `TR`, `US`, `GB`, `DE` seçici ve `YTM_REGION`)
- [x] Ruh hali / tür kategorisine göre çalma listeleri
- [x] Kişisel karışımlar: Senin Karışımın, Keşif Karışımı, Yeni Çıkanlar Karışımı (Giriş)

## 2. Arama
- [x] Anlık arama önerileri
- [x] Birleşik sonuçlar: en iyi sonuç, şarkılar, videolar, albümler, sanatçılar, çalma listeleri
- [x] Filtreler: Şarkılar, Videolar, Albümler, Sanatçılar, Çalma listeleri, Topluluk listeleri, Podcast'ler
- [x] Sonuçlarda daha fazlası yükleme
- [x] Arama geçmişi (yerel, oturumlar arası kalıcı)

## 3. Sayfalar
- [x] Albüm sayfası: kapak, yıl, tür (albüm/single/EP), şarkı listesi, süre, tümünü çal, karıştır, kitaplığa kaydet
- [x] Sanatçı sayfası: popüler şarkılar, albümler, single'lar, videolar, benzer sanatçılar, karıştır, radyo, abone ol
- [x] Çalma listesi sayfası: açıklama, yazar, şarkı sayısı ve süre, sayfalı yükleme, sahip olunan listeyi yeniden adlandırma ve silme, kitaplığa kaydetme
- [ ] Podcast ve bölüm sayfaları

## 4. Çalma ve oynatıcı
- [x] Çal / duraklat, önceki / sonraki, ileri-geri sarma
- [x] Ses seviyesi, sessiz, karıştırma, tekrar ve çalma oturumu (oturumlar arası kalıcı)
- [x] Karıştırma (shuffle)
- [x] Tekrar modları: kapalı, tümü, tek şarkı
- [x] Sıra: sıradakine ekle, sıranın sonuna ekle, sıradakine taşı, tek tıkla yukarı/aşağı yeniden sıralama, sıradan çıkar, sırayı temizle
- [x] Radyo başlat: şarkıdan, albümden, sanatçıdan, çalma listesinden
- [x] Otomatik çalma: sıra bitince benzer şarkılarla devam (ayarlardan açılıp kapatılabilir)
- [x] Bir sonraki şarkıyı önceden yükleme ve Crossfade (geçiş yumuşatma: kapalı / 2s–8s)
- [x] Ses normalizasyonu (loudness, ayarlardan açılıp kapatılabilir)
- [x] Ses kalitesi seçimi (düşük / normal / yüksek)
- [x] 10-Bant DSP Ekolayzer (ön ayarlar: Düz, Bas, Vokal, Rock, Elektronik + 10 etkileşimli bant sürgüsü)
- [x] Uyku zamanlayıcısı (15 / 30 / 45 / 60 dk veya şarkı sonu, alt çubukta canlı geri sayım rozeti)
- [ ] Şarkı ↔ video geçişi (desteklenen şarkılarda)
- [x] Ses dalgası / ilerleme çubuğu (önbellek ilerlemesiyle)

## 5. Şu an çalıyor
- [x] Kapak, başlık, sanatçı, albüm
- [x] Sıradaki sekmesi (sıra temizleme, sağ tık menüsü ve tek tıkla yukarı/aşağı taşıma dahil)
- [x] Şarkı sözleri (düz metin; destekleniyorsa zaman senkronlu, otomatik kaydırma, tıklayıp sarma ve kaynak bilgisi)
- [x] İlgili sekmesi: benzer şarkılar, sanatçılar, listeler
- [x] Alt çubuk ve sağ panelde `⋮` menüsü, simgeli bağlam menüsü, sağ tık menüsü ve "Meraklısı için istatistikler"
- [ ] Tam ekran şu an çalıyor görünümü

## 6. Kitaplık (Giriş)
- [~] Çalma listeleri, şarkılar, albümler, sanatçılar (abonelikler ayrı bir görünüm değil)
- [x] Beğenilen şarkılar
- [x] Geçmiş (son çalınanlar)
- [ ] Yüklenen müzikler (kullanıcının kendi dosyaları)
- [x] Kitaplığa ekle / kitaplıktan çıkar (çalma listeleri ve albümler)

## 7. Etkileşim (Giriş)
- [x] Beğen / beğenme / beğeniyi kaldır
- [x] Çalma listesi oluşturma, yeniden adlandırma, silme; şarkı ekleme ve çıkarma
- [x] Sanatçıya abone olma / abonelikten çıkma
- [x] Paylaş (bağlantıyı kopyala)

## 8. Hesap ve ayarlar
- [x] Google hesabıyla giriş (tarayıcı penceresiyle 2 aşamalı giriş, yerel tarayıcı çerezleri veya elle çerez)
- [x] Hesap bilgisi ve avatar
- [~] Dil ve bölge (Keşfet listelerinde ülke seçici; genel dil/bölge `YTM_LANG` / `YTM_REGION` ortam değişkenleri ile)
- [~] Gizlilik: arama geçmişini duraklatma / temizleme ve akış önbelleğini temizleme
- [x] Ses kalitesi, normalizasyon, crossfade, 10-bant ekolayzer, uyku zamanlayıcısı ve otomatik çalma ayarları
- [x] Otomatik güncelleme denetleyici (GitHub Releases, Hakkında sekmesinde)

## 9. Masaüstüne özel
- [x] Medya tuşları ve işletim sistemi medya kontrolleri (Windows SMTC)
- [x] Sistem tepsisi simgesi, kapatınca tepsiye küçültme ve arka planda çalma
- [ ] Mini oynatıcı
- [x] Klavye kısayolları (boşluk, ← →, Ctrl+F...)
- [x] Yerel dosyaları tarama ve çalma (`Müziğim → Yerel dosyalar`: mp3, m4a, flac, wav, ogg, opus)
- [x] Çevrimdışı indirme (`.m4a` olarak yerel klasöre indirme)
- [ ] Discord zengin durum / last.fm scrobble (YouTube Music'te yok, ek özellik)

## Performans hedefleri
- Boşta 60 MB'ın altında RAM ve yaklaşık %0 CPU
- Çalarken %1–2 CPU
- 300 ms'nin altında açılış süresi
- Arayüz iş parçacığı hiç bloklanmaz: ağ, kod çözme ve resim çözme ayrı iş parçacıklarında
- Küçük resimler, gereken boyutta çözülür ve LRU önbellekte tutulur
