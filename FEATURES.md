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
- [~] Sonsuz kaydırma (devam token'ları) — çalma listeleri ve beğenilen şarkılarda aktif
- [x] Keşfet sayfası: yeni çıkanlar, listeler (charts), ruh halleri ve türler
- [~] Ülkeye göre listeler: en iyi şarkılar, en iyi videolar, trendler, en iyi sanatçılar (`YTM_REGION` ile)
- [x] Ruh hali / tür kategorisine göre çalma listeleri
- [x] Kişisel karışımlar: Senin Karışımın, Keşif Karışımı, Yeni Çıkanlar Karışımı (Giriş)

## 2. Arama
- [x] Anlık arama önerileri
- [x] Birleşik sonuçlar: en iyi sonuç, şarkılar, videolar, albümler, sanatçılar, çalma listeleri
- [x] Filtreler: Şarkılar, Videolar, Albümler, Sanatçılar, Topluluk listeleri, Podcast'ler
- [ ] Sonuçlarda daha fazlası yükleme
- [x] Arama geçmişi (yerel)

## 3. Sayfalar
- [x] Albüm sayfası: kapak, yıl, tür (albüm/single/EP), şarkı listesi, süre, tümünü çal, karıştır
- [~] Sanatçı sayfası: popüler şarkılar, albümler, single'lar, videolar, benzer sanatçılar, karıştır, radyo (abone ol API'de hazır, arayüzde eklenecek)
- [x] Çalma listesi sayfası: açıklama, yazar, şarkı sayısı ve süre, sayfalı yükleme
- [ ] Podcast ve bölüm sayfaları

## 4. Çalma ve oynatıcı
- [x] Çal / duraklat, önceki / sonraki, ileri-geri sarma
- [x] Ses seviyesi ve sessiz (oturumlar arası kalıcı)
- [x] Karıştırma (shuffle)
- [x] Tekrar modları: kapalı, tümü, tek şarkı
- [~] Sıra: sıradakine ekle, sıranın sonuna ekle, sıradakine taşı, sıradan çıkar (sürükleyerek yeniden sıralama henüz yok)
- [x] Radyo başlat: şarkıdan, albümden, sanatçıdan, çalma listesinden
- [x] Otomatik çalma: sıra bitince benzer şarkılarla devam
- [x] Boşluksuz geçiş ve bir sonraki şarkıyı önceden yükleme
- [x] Ses normalizasyonu (loudness)
- [ ] Ses kalitesi seçimi (düşük / normal / yüksek)
- [ ] Şarkı ↔ video geçişi (desteklenen şarkılarda)
- [x] Ses dalgası / ilerleme çubuğu (önbellek ilerlemesiyle)

## 5. Şu an çalıyor
- [x] Kapak, başlık, sanatçı, albüm
- [x] Sıradaki sekmesi
- [x] Şarkı sözleri (düz metin; destekleniyorsa zaman senkronlu)
- [x] İlgili sekmesi: benzer şarkılar, sanatçılar, listeler
- [ ] Tam ekran şu an çalıyor görünümü

## 6. Kitaplık (Giriş)
- [x] Çalma listeleri, şarkılar, albümler, sanatçılar, abonelikler
- [x] Beğenilen şarkılar
- [x] Geçmiş (son çalınanlar)
- [ ] Yüklenen müzikler (kullanıcının kendi dosyaları)
- [ ] Kitaplığa ekle / kitaplıktan çıkar

## 7. Etkileşim (Giriş)
- [~] Beğen / beğeniyi kaldır (beğenme eylemi arayüzde eklenecek)
- [~] Çalma listesi oluşturma, düzenleme, silme; şarkı ekleme ve çıkarma (`ytm-api`'de hazır, arayüzde eklenecek)
- [~] Sanatçıya abone olma / abonelikten çıkma (`ytm-api`'de hazır, arayüzde eklenecek)
- [ ] Paylaş (bağlantıyı kopyala)

## 8. Hesap ve ayarlar
- [x] Google hesabıyla giriş (tek tıkla tarayıcı penceresi, yerel tarayıcı çerezleri veya elle çerez)
- [x] Hesap bilgisi ve avatar
- [~] Dil ve bölge (`YTM_LANG` / `YTM_REGION` ortam değişkenleri)
- [ ] Gizli mod / geçmişi duraklat
- [ ] Ses kalitesi, normalizasyon ve otomatik çalma ayarları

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
