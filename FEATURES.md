# YouTube Music özellik listesi

Bu liste, YouTube Music'in (web ve masaüstü kullanımı) sunduğu özelliklerin ve ytmusic-rs'teki durumlarının kaydıdır.

Durum işaretleri:
- `[x]`: yapıldı
- `[~]`: kısmen yapıldı
- `[ ]`: henüz yapılmadı

"Giriş" yazan özellikler bir Google hesabıyla oturum açmayı gerektirir.

## 1. Keşif ve ana sayfa
- [ ] Ana sayfa akışı: hızlı seçimler, senin için karışımlar, önerilen albümler, yeniden dinle
- [ ] Ruh hali / tür çipleri (Enerji, Rahatla, Odak, Antrenman, Yolculuk, Parti, Uyku...)
- [ ] Sonsuz kaydırma (devam token'ları)
- [ ] Keşfet sayfası: yeni çıkanlar, listeler (charts), ruh halleri ve türler
- [ ] Ülkeye göre listeler: en iyi şarkılar, en iyi videolar, trendler, en iyi sanatçılar
- [ ] Ruh hali / tür kategorisine göre çalma listeleri
- [ ] Kişisel karışımlar: Senin Karışımın, Keşif Karışımı, Yeni Çıkanlar Karışımı (Giriş)

## 2. Arama
- [ ] Anlık arama önerileri
- [ ] Birleşik sonuçlar: en iyi sonuç, şarkılar, videolar, albümler, sanatçılar, çalma listeleri
- [ ] Filtreler: Şarkılar, Videolar, Albümler, Sanatçılar, Topluluk listeleri, Podcast'ler
- [ ] Sonuçlarda daha fazlası yükleme
- [ ] Arama geçmişi (yerel)

## 3. Sayfalar
- [ ] Albüm sayfası: kapak, yıl, tür (albüm/single/EP), şarkı listesi, süre, tümünü çal, karıştır
- [ ] Sanatçı sayfası: popüler şarkılar, albümler, single'lar, videolar, benzer sanatçılar, abone ol, karıştır, radyo
- [ ] Çalma listesi sayfası: açıklama, yazar, şarkı sayısı ve süre, sayfalı yükleme
- [ ] Podcast ve bölüm sayfaları

## 4. Çalma ve oynatıcı
- [ ] Çal / duraklat, önceki / sonraki, ileri-geri sarma
- [ ] Ses seviyesi ve sessiz
- [ ] Karıştırma (shuffle)
- [ ] Tekrar modları: kapalı, tümü, tek şarkı
- [ ] Sıra: sıradakine ekle, sıranın sonuna ekle, sıradan çıkar, sürükleyerek yeniden sırala
- [ ] Radyo başlat: şarkıdan, albümden, sanatçıdan, çalma listesinden
- [ ] Otomatik çalma: sıra bitince benzer şarkılarla devam
- [ ] Boşluksuz geçiş ve bir sonraki şarkıyı önceden yükleme
- [ ] Ses normalizasyonu (loudness)
- [ ] Ses kalitesi seçimi (düşük / normal / yüksek)
- [ ] Şarkı ↔ video geçişi (desteklenen şarkılarda)
- [ ] Ses dalgası / ilerleme çubuğu

## 5. Şu an çalıyor
- [ ] Kapak, başlık, sanatçı, albüm
- [ ] Sıradaki sekmesi
- [ ] Şarkı sözleri (düz metin; destekleniyorsa zaman senkronlu)
- [ ] İlgili sekmesi: benzer şarkılar, sanatçılar, listeler
- [ ] Tam ekran şu an çalıyor görünümü

## 6. Kitaplık (Giriş)
- [ ] Çalma listeleri, şarkılar, albümler, sanatçılar, abonelikler
- [ ] Beğenilen şarkılar
- [ ] Geçmiş (son çalınanlar)
- [ ] Yüklenen müzikler (kullanıcının kendi dosyaları)
- [ ] Kitaplığa ekle / kitaplıktan çıkar

## 7. Etkileşim (Giriş)
- [ ] Beğen / beğenme
- [ ] Çalma listesi oluşturma, düzenleme, silme; şarkı ekleme ve çıkarma
- [ ] Sanatçıya abone olma / abonelikten çıkma
- [ ] Paylaş (bağlantıyı kopyala)

## 8. Hesap ve ayarlar
- [ ] Google hesabıyla giriş (tarayıcı çerezleri / OAuth cihaz akışı)
- [ ] Hesap bilgisi ve avatar
- [ ] Dil ve bölge
- [ ] Gizli mod / geçmişi duraklat
- [ ] Ses kalitesi, normalizasyon ve otomatik çalma ayarları

## 9. Masaüstüne özel
- [ ] Medya tuşları ve işletim sistemi medya kontrolleri (MPRIS / SMTC / Now Playing)
- [ ] Sistem tepsisi simgesi, küçültünce arka planda çalma
- [ ] Mini oynatıcı
- [ ] Klavye kısayolları (boşluk, ← →, Ctrl+F...)
- [ ] Yerel dosyaları çalma (Müziğim → Yerel dosyalar)
- [ ] Çevrimdışı indirme (YouTube Premium'a özel; kapsam dışı olabilir)
- [ ] Discord zengin durum / last.fm scrobble (YouTube Music'te yok, ek özellik)

## Performans hedefleri
- Boşta 60 MB'ın altında RAM ve yaklaşık %0 CPU
- Çalarken %1–2 CPU
- 300 ms'nin altında açılış süresi
- Arayüz iş parçacığı hiç bloklanmaz: ağ, kod çözme ve resim çözme ayrı iş parçacıklarında
- Küçük resimler, gereken boyutta çözülür ve LRU önbellekte tutulur
