<div align="center">

<img src="docs/logo.png" alt="GitRust Logosu" width="84" />

# GitRust

**[GPUI](https://www.gpui.rs/) ile geliştirilmiş, GPU hızlandırmalı, saf Rust yerel masaüstü Git ve GitHub istemcisi.**

[![CI](https://github.com/TheRaven815/gitrust/actions/workflows/ci.yml/badge.svg)](https://github.com/TheRaven815/gitrust/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust 1.99+](https://img.shields.io/badge/Rust-1.99%2B%20(Edition%202024)-orange.svg)](https://www.rust-lang.org/)
[![Zero Unsafe](https://img.shields.io/badge/unsafe-forbid-brightgreen.svg)](Cargo.toml)
[![Platform](https://img.shields.io/badge/Platform-Windows%20x64-0078D6.svg)](.github/workflows/release.yml)

[English](README.md) · **Türkçe**

<br />

<img src="docs/screenshots/diff-changes.png" alt="GitRust — Çalışma Değişiklikleri ve Sözdizimi Vurgulu Yan Yana Diff Görüntüleyici" width="100%" />

</div>

---

## Genel Bakış

**GitRust**, 120Hz+ düşük gecikmeli GPU tabanlı masaüstü arayüzünü, arayüzden bağımsız ve sıfır-`unsafe` bir Rust Git motoruyla birleştirir. Electron ve WebView yükünü ortadan kaldırmak için tasarlanmıştır; tek ve hafif bir yerel ikili dosya içinde anlık depo geçişi, sanallaştırılmış commit geçmişi, zengin sözdizimi vurgulu diff görüntüleme, birinci sınıf Git Worktree desteği ve yerel GitHub iş akışları sunar.

### Öne Çıkanlar

- **Saf Rust ve GPU Render:** GPUI tabanlı yerel masaüstü arayüzü — Chromium, Electron veya JS paketi yükü yok.
- **Sıfır `unsafe` Kod:** [`Cargo.toml`](Cargo.toml) içinde çalışma alanı genelinde `unsafe_code = "forbid"` ile zorunlu kılınır.
- **Klavye Odaklı ve Erişilebilir:** Komut Paleti, hızlı depo/dal geçişleri, odak halkalı gezinti ve WCAG AAA Yüksek Kontrast temaları.
- **Anlık Çift Dil Desteği:** Uygulamayı yeniden başlatmadan **Türkçe** ve **İngilizce** arasında anında geçiş.
- **Çevrimdışı ve Öngörülebilir:** Kilit çakışması yaratmayan Git sorguları (`GIT_OPTIONAL_LOCKS=0`) ve tamamen çevrimdışı, deterministik test paketi.

---

## Ekran Görüntüleri

<table>
  <tr>
    <td width="50%">
      <strong>Commit Geçmişi ve Commit Müfettişi</strong><br />
      <sub>Vektörel commit grafiği, dal/etiket kenar çubuğu ve hızlı işlemler ile iki satırlı dosya listesi sunan sadeleştirilmiş Commit Müfettişi.</sub>
      <br /><br />
      <img src="docs/screenshots/history-cockpit.png" alt="Commit Geçmişi ve Commit Müfettişi" width="100%" />
    </td>
    <td width="50%">
      <strong>Değişiklikler ve Yan Yana Diff Görüntüleyici</strong><br />
      <sub>Birleşik veya Klasik sahneleme modları, commit oluşturucu, satır içi kelime düzeyinde fark vurgusu, hunk bazlı sahneleme ve genel bakış cetveli.</sub>
      <br /><br />
      <img src="docs/screenshots/diff-changes.png" alt="Değişiklikler ve Yan Yana Diff Görüntüleyici" width="100%" />
    </td>
  </tr>
  <tr>
    <td width="50%">
      <strong>Commit Diff ve Kod İnceleme</strong><br />
      <sub>Devre kesici korumalı sözdizimi renklendirmesi, dosyalar arası hızlı geçiş ve müfettişle senkronize seçili dosya takibi.</sub>
      <br /><br />
      <img src="docs/screenshots/commit-diff.png" alt="Commit Diff Görüntüleyici" width="100%" />
    </td>
    <td width="50%">
      <strong>Ayarlar, Temalar ve Entegrasyonlar</strong><br />
      <sub>Canlı tema ve dil seçimi, WCAG AAA yüksek kontrast, otomatik fetch, harici editör/terminal algılama, OS Kasası hesapları ve SHA-256 doğrulamalı güncellemeler.</sub>
      <br /><br />
      <img src="docs/screenshots/settings.png" alt="Ayarlar Paneli" width="100%" />
    </td>
  </tr>
</table>

---

## Özellikler

### Yerel Kokpit Arayüzü ve Erişilebilirlik
- **3 Sütunlu Uyarlanabilir Düzen:** Aktivite Çubuğu, daraltılabilir Sol Kenar Çubuğu, çok sekmeli Orta Çalışma Alanı (Geçmiş, Değişiklikler, Commit Diff, Dosyalar, PR / GitHub, Çakışmalar, Blame, Karşılaştır) ve alta sabitlenebilen veya gizlenebilen Commit Müfettişi.
- **Sanallaştırılmış Listeler:** 10.000+ commit ve dosya arasında düşük bellek tüketimiyle akıcı kaydırma.
- **Temalar ve Yüksek Kontrast:** Anında değiştirilebilen **Sistem**, **Koyu** ve **Açık** temaların yanında **WCAG AAA** Yüksek Kontrast Koyu/Açık modları (`Alt+Shift+H`).
- **Canlı Yerelleştirme:** Dahili Türkçe (`tr`) ve İngilizce (`en`) arayüz desteği ve `GITRUST_LANG` başlangıç ortam değişkeni.

### Günlük Git ve Diff Motoru
- **Birleşik ve Klasik Sahneleme Modları:** Tek adımlı onay kutusu commit akışı (GitHub Desktop tarzı) ile klasik Staged/Unstaged iş akışı arasında anında geçiş; hunk/blok bazlı sahneleme, geri alma ve tek tıkla **Son Commit'i Geri Al**.
- **Yüksek Performanslı Diff Görüntüleyici:** Yan Yana (Split) ve Birleşik (Unified) görünümler, kelime düzeyinde fark vurgusu, kübik bezier bağlantı şeritleri, etkileşimli genel bakış cetveli, görsel diff önizlemesi ve doğru ikili (binary) / büyük dosya korumaları.
- **Devre Kesicili Sözdizimi Renklendirme:** Küçültülmüş (minified) veya devasa dosyaların arayüzü kilitlemesini önlemek için satır uzunluğu, kapsam derinliği ve süre limitleriyle korunan asenkron `syntect` renklendirmesi.
- **Akıllı Senkronizasyon ve Otomatik Fetch:** Hiç soru sormayan tek tık Pull (fast-forward yapar, çakışan yerel değişiklikleri otomatik stash eder, ayrışmış geçmişi merge eder — `pull.rebase` ayarlıysa rebase), sıradan dallar için tek tık Push (yalnızca alışılmadık hedeflerde Akıllı Push önizlemesi), OID kilitli `--force-with-lease`, belirli bir commit'e kadar push ve arka planda otomatik fetch.

### Commit Grafiği ve Kod Analizi
- **Vektörel Commit Grafiği:** Yüksek DPI kübik bezier şerit çizimi, sayfalandırılmış geçmiş, soluklaştırılmış Conventional Commit önekleri ve yapılandırılmış arama (`author:`, `branch:`, `path:`, `after:`, `before:`, SHA, anahtar kelime).
- **Derin İnceleme:** Birden fazla seçili commit'in birleşik net diff'i, dosya geçmişi, satır satır Git Blame ve herhangi iki revizyonu karşılaştırma.
- **Dahili Proje Gezgini:** Satır içi Git kenar diff göstergesi, tek hunk geri alma ve işlenmiş Markdown önizlemeli kod görüntüleyici/düzenleyici.

### Gelişmiş Git ve Çoklu Depo İş Akışları
- **Çoklu Depo Grupları ve Toplu Senkronizasyon:** Depoları SQLite destekli daraltılabilir gruplar halinde düzenleme, sembolik bağlantı/junction döngü korumalı iç içe depo tarama, açılışta tüm depoları fetch etme ve tüm depolar ya da bir grup için kenar çubuğunda satır satır canlı ilerlemeyle toplu Fetch / Pull / Push (toplu Pull yalnızca fast-forward yapar, ayrışmış depoları atlar).
- **Birinci Sınıf Git Worktree Desteği:** Worktree oluşturma, kilitleme/kilidi açma, temizleme (prune), silme, yerinde bağlam değiştirme ve tek tıkla **Ana Worktree ile Eşitle**.
- **Çakışma Çözümü ve Kurtarma:** Devam eden işlemler için kalıcı üst bilgi çubuğu (`Devam Et` / `Atla` / `İptal Et`) ve dahili 3 yönlü görsel çakışma çözücü.
- **İleri Düzey İşlemler:** Commit önizlemeli Merge, Görsel Etkileşimli Rebase (`pick` / `reword` / `squash` / `fixup` / `drop` + yeniden sıralama), Cherry-Pick, Revert ve etkilenen dosya önizlemeli Reset (`soft` / `mixed` / `hard` / `keep`).
- **Katmanlı Stash ve Bağımsız Yama Rafı (Patch Shelf):** Stash'lerdeki Staged/Unstaged/Untracked katmanlarını ayrı inceleme veya `refs/stash`'e dokunmadan bağımsız yama rafları saklama.
- **Depo Yönetimi:** Uzak sunucular (ayrı fetch/push URL'leri), Git LFS (`pull` / `fetch` / `prune`) ve Git Submodules (`status` / `init` / `update` / `sync`) yönetimi.

### GitHub Entegrasyonu
- **Esnek Kimlik Doğrulama:** **Hızlı Giriş** (`gh` CLI veya Git Credential Manager üzerinden otomatik içe aktarma), **Personal Access Token (PAT)** veya **OAuth Device Flow** ile giriş — işletim sistemi kasasında (Windows Credential Manager, macOS Keychain, Linux Secret Service) güvenle saklanır. Çoklu hesap ve GitHub Enterprise Server (GHES) desteklenir.
- **Pull Request ve Depo İşlemleri:** PR listeleme, filtreleme, `.github/PULL_REQUEST_TEMPLATE.md` otomatik yüklemeli PR oluşturma, tek tıkla yerel PR checkout (fork PR'ları dahil), GitHub'dan klonlama, tek tıkla yayınlama, fork eşitleme ve canlı GitHub Actions CI durum rozetleri.

### Güvenlik ve Bütünlük
- **Çalışma Alanı Genelinde Bellek Güvenliği:** Hem `gitrust-core` hem `gitrust-app` içinde `unsafe_code = "forbid"`.
- **Otomatik Gizli Bilgi Maskeleme:** Loglarda, hata mesajlarında ve uzak URL görünümlerinde kimlik bilgileri, token'lar (`ghp_`, `github_pat_`, `Bearer`, `Basic`) ve URL sorgu sırları otomatik olarak maskelenir.
- **SHA-256 Doğrulamalı Güncellemeler:** Saf Rust FIPS 180-4 SHA-256 doğrulamasına sahip dahili GitHub Releases güncelleme denetleyicisi.

---

## Klavye Kısayolları

GitRust platforma yerel değiştirici tuşları kullanır (Windows/Linux üzerinde `Ctrl`, macOS üzerinde `Cmd`):

| Kısayol | İşlev |
| --- | --- |
| `Ctrl+Shift+P` | Komut Paletini Aç |
| `Ctrl+O` | Hızlı Depo Değiştirici |
| `Ctrl+T` | Dal (Branch) Değiştir veya Filtrele |
| `Ctrl+K` | Çalışma Değişiklikleri ve Commit Oluşturucuya Odaklan |
| `Ctrl+L` | Commit Geçmişine Odaklan |
| `Ctrl+Enter` | Hazırlanan Değişiklikleri Commit Et |
| `Ctrl+Shift+Enter` | Commit ve Push Et |
| `Ctrl+Shift+K` | Push Penceresini Aç |
| `Ctrl+B` | Log İçinde Dal Sütununu Ayır / Birleştir |
| `Ctrl+\` | Sol Kenar Çubuğunu Aç / Kapat |
| `Ctrl+1` .. `Ctrl+5` | Kenar Çubuğu Sekmeleri (Depolar, Değişiklikler, Worktree, Stash/Raf, PR'lar) |
| `Alt+Shift+H` | WCAG AAA Yüksek Kontrast Modunu Aç / Kapat |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Arayüzü Yakınlaştır / Uzaklaştır / Ölçeği Sıfırla (%100) |
| `Tab` / `Shift+Tab` | Kokpit Bölgeleri Arasında Odak Gezintisi |
| `F2` | Seçili Dalı veya Öğeyi Yeniden Adlandır |
| `Esc` | Açık Pencereyi veya Menüyü Kapat |

---

## Mimari

```text
gitrust/
├── crates/
│   ├── gitrust-core/        # Saf Rust Git motoru, asenkron işleyici, SQLite depo kaydı,
│   │                        # diff/vurgulama/analiz, GitHub API & auth, güvenlik, güncelleyici
│   └── gitrust-app/         # GPUI masaüstü kokpit kabuğu, temalar, a11y, kısayollar ve görünümler
├── docs/
│   └── screenshots/         # Dokümantasyonda kullanılan uygulama ekran görüntüleri
├── packaging/               # Paketleme betikleri (Windows MSI/NSIS/ZIP ve macOS/Linux betikleri)
└── .github/workflows/       # Windows x64 CI denetimleri ve etiketli GitHub Release hattı
```

| Crate | Sorumluluk |
| --- | --- |
| [`crates/gitrust-core`](crates/gitrust-core) | Saf Rust Git CLI/motor katmanı, kilitsiz durum ve geçmiş yükleyicileri, diff ayrıştırıcı, `syntect` renklendirici, SQLite depo kaydı, GitHub REST/Auth istemcisi, gizli bilgi maskeleme ve çevrimdışı test paketleri. |
| [`crates/gitrust-app`](crates/gitrust-app) | Yerel GPUI masaüstü uygulama kabuğu, tema ve yüksek kontrast paletleri, TR/EN yerelleştirme, klavye gezintisi, diff/grafik/gezgin/PR/ayarlar ekranları ve diyaloglar. |

---

## Başlarken

### Gereksinimler
- **Rust** `1.99` veya daha yeni (`edition = "2024"`)
- **Git** kurulu ve `PATH` üzerinde erişilebilir
- **İsteğe bağlı (yalnızca Linux kaynak derlemeleri için):** Wayland + X11 masaüstü kütüphaneleri:
  ```bash
  sudo apt-get install -y pkg-config libssl-dev libfontconfig1-dev \
    libx11-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libvulkan-dev libdbus-1-dev libsecret-1-dev
  ```

### Derleme ve Çalıştırma

```bash
# Depoyu klonlayın
git clone https://github.com/TheRaven815/gitrust.git
cd gitrust

# Masaüstü uygulamasını çalıştırın
cargo run -p gitrust-app

# Optimize edilmiş release ikili dosyasını derleyin
cargo build --release -p gitrust-app

# Arayüzsüz (headless) CLI tanılamasını çalıştırın (GPUI olmadan)
cargo run -p gitrust-app --no-default-features
```

### Ortam Değişkenleri
- `GITRUST_LANG` veya `GITRUST_LOCALE` — Başlangıç arayüz dilini belirler (`en` veya `tr`).

---

## Test ve Kalite Kontrolleri

Test paketi tamamen çevrimdışı ve deterministiktir (gömülü bir Git bundle örneği ile çalışır):

```bash
# Kod biçimlendirme ve sıkı pedantic lint kontrolleri
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Tam çalışma alanı test paketi (birim, entegrasyon, diff stres, uç durumlar, performans bütçeleri)
cargo test --workspace

# Headless derleme ve test doğrulaması
cargo check -p gitrust-app --no-default-features
cargo test --workspace --no-default-features

# Release performans bütçesi kıyaslamaları
cargo test --release -p gitrust-core --test integration perf_budgets -- --nocapture
```

---

## Paketleme ve Sürümler

CI ve resmi GitHub sürümleri **Windows x64** (`x86_64-pc-windows-msvc`) hedefini kullanır:

- **Sürekli Entegrasyon** ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)): `windows-latest` üzerinde `rustfmt`, `clippy -D warnings`, headless kontrolleri, tam çevrimdışı test paketini ve release derlemesini doğrular.
- **Otomatik Sürümler** ([`.github/workflows/release.yml`](.github/workflows/release.yml)): Bir sürüm etiketi (`v*`) push edildiğinde [`packaging/package-windows.ps1`](packaging/package-windows.ps1) aracılığıyla Windows x64 `.zip`, WiX `.msi` ve NSIS `.exe` paketlerini üretir, birleşik `SHA256SUMS.txt` oluşturur ve GitHub Release yayınlar.
- Kaynak koddan diğer platformlar için macOS (`packaging/package-macos.sh`) ve Linux (`packaging/package-linux.sh`) paketleme betikleri de [`packaging/`](packaging/) klasöründe yer alır.

---

## Lisans

[MIT Lisansı](LICENSE) ile lisanslanmıştır.
