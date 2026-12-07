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
- [x] Albüm sayfası: kapak, yıl, tür (albüm/single/EP), şarkı listesi, süre, tümünü çal, karıştır
- [x] Sanatçı sayfası: popüler şarkılar, albümler, single'lar, videolar, benzer sanatçılar, karıştır, radyo, abone ol
- [x] Çalma listesi sayfası: açıklama, yazar, şarkı sayısı ve süre, sayfalı yükleme, sahip olunan listeyi silme
- [ ] Podcast ve bölüm sayfaları

## 4. Çalma ve oynatıcı
- [x] Çal / duraklat, önceki / sonraki, ileri-geri sarma
- [x] Ses seviyesi, sessiz, karıştırma, tekrar ve çalma oturumu (oturumlar arası kalıcı)
- [x] Karıştırma (shuffle)
- [x] Tekrar modları: kapalı, tümü, tek şarkı
- [~] Sıra: sıradakine ekle, sıranın sonuna ekle, sıradakine taşı, yukarı/aşağı taşı, sıradan çıkar, sırayı temizle (sürükleyerek yeniden sıralama henüz yok)
- [x] Radyo başlat: şarkıdan, albümden, sanatçıdan, çalma listesinden
- [x] Otomatik çalma: sıra bitince benzer şarkılarla devam (ayarlardan açılıp kapatılabilir)
- [~] Bir sonraki şarkıyı önceden yükleme (gerçek boşluksuz / gapless ses birleştirme henüz yok)
- [x] Ses normalizasyonu (loudness, ayarlardan açılıp kapatılabilir)
- [ ] Ses kalitesi seçimi (düşük / normal / yüksek)
- [ ] Şarkı ↔ video geçişi (desteklenen şarkılarda)
- [x] Ses dalgası / ilerleme çubuğu (önbellek ilerlemesiyle)

## 5. Şu an çalıyor
- [x] Kapak, başlık, sanatçı, albüm
- [x] Sıradaki sekmesi (sıra temizleme ve yukarı/aşağı taşıma dahil)
- [x] Şarkı sözleri (düz metin; destekleniyorsa zaman senkronlu, otomatik kaydırma, tıklayıp sarma ve kaynak bilgisi)
- [x] İlgili sekmesi: benzer şarkılar, sanatçılar, listeler
- [ ] Tam ekran şu an çalıyor görünümü

## 6. Kitaplık (Giriş)
- [~] Çalma listeleri, şarkılar, albümler, sanatçılar (abonelikler ayrı bir görünüm değil)
- [x] Beğenilen şarkılar
- [x] Geçmiş (son çalınanlar)
- [ ] Yüklenen müzikler (kullanıcının kendi dosyaları)
- [ ] Kitaplığa ekle / kitaplıktan çıkar

## 7. Etkileşim (Giriş)
- [x] Beğen / beğenme / beğeniyi kaldır
- [~] Çalma listesi oluşturma, silme; şarkı ekleme ve çıkarma (ad/açıklama düzenleme henüz yok)
- [x] Sanatçıya abone olma / abonelikten çıkma
- [x] Paylaş (bağlantıyı kopyala)

## 8. Hesap ve ayarlar
- [x] Google hesabıyla giriş (tarayıcı penceresiyle 2 aşamalı giriş, yerel tarayıcı çerezleri veya elle çerez)
- [x] Hesap bilgisi ve avatar
- [~] Dil ve bölge (Keşfet listelerinde ülke seçici; genel dil/bölge `YTM_LANG` / `YTM_REGION` ortam değişkenleri ile)
- [ ] Gizli mod / geçmişi duraklat
- [~] Ses normalizasyonu ve otomatik çalma ayarları (ses kalitesi seçimi henüz yok)

## 9. Masaüstüne özel
- [ ] Medya tuşları ve işletim sistemi medya kontrolleri (MPRIS / SMTC / Now Playing)
- [ ] Sistem tepsisi simgesi, küçültünce arka planda çalma
- [ ] Mini oynatıcı
- [x] Klavye kısayolları (boşluk, ← →, Ctrl+F...)
- [ ] Yerel dosyaları çalma (Müziğim → Yerel dosyalar)
- [ ] Çevrimdışı indirme (YouTube Premium'a özel; kapsam dışı olabilir)
- [ ] Discord zengin durum / last.fm scrobble (YouTube Music'te yok, ek özellik)

## Performans hedefleri
- Boşta 60 MB'ın altında RAM ve yaklaşık %0 CPU
- Çalarken %1–2 CPU
- 300 ms'nin altında açılış süresi
- Arayüz iş parçacığı hiç bloklanmaz: ağ, kod çözme ve resim çözme ayrı iş parçacıklarında
- Küçük resimler, gereken boyutta çözülür ve LRU önbellekte tutulur
