//! In-app GitHub Releases updater controller, background auto-checker, top-bar notification pill,
//! and bilingual (TR/EN) `AppUpdateDialog` modal.

#[cfg(any(feature = "gui", test))]
use std::future::Future;
#[cfg(any(feature = "gui", test))]
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(any(feature = "gui", test))]
use std::task::{Poll, Waker};
#[cfg(feature = "gui")]
use std::time::Duration;

use gitrust_core::{
    CancellationToken, Locale, PreparedUpdate, ReleaseAsset, SemVer, UpdateDownloadStage,
    format_update_bytes,
};

#[cfg(any(feature = "gui", test))]
use gitrust_core::{CoreResult, UpdateDownloadProgress};

#[cfg(feature = "gui")]
use gitrust_core::{
    AUTO_CHECK_INTERVAL_SECS, CURRENT_APP_VERSION, CoreError, DEFAULT_UPDATE_REPO_SLUG,
    UpdateCheckResult, UpdateInstallAction, active_locale, apply_downloaded_update,
    check_for_updates, current_unix_secs, default_updates_cache_dir, download_and_prepare_update,
    releases_page_url, should_auto_check,
};
#[cfg(feature = "gui")]
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

#[cfg(feature = "gui")]
use crate::components::overlays::ActiveOverlay;
#[cfg(feature = "gui")]
use crate::components::status_bar::NoticeLevel;
#[cfg(feature = "gui")]
use crate::components::ui_icons::{UiIcon, render_ui_icon};
#[cfg(feature = "gui")]
use crate::theme::active_palette;
#[cfg(feature = "gui")]
use crate::workspace::CockpitWorkspace;

/// Release metadata cached in UI state when a newer GitHub Release is discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppUpdateRelease {
    pub version: SemVer,
    pub tag_name: String,
    pub release_name: String,
    pub release_url: String,
    pub notes: String,
    pub published_at: Option<String>,
    pub recommended_asset: Option<ReleaseAsset>,
}

/// Finite state machine for the in-app GitHub Releases updater.
#[derive(Debug, Clone, Default)]
pub enum AppUpdateState {
    #[default]
    Idle,
    Checking {
        manual: bool,
    },
    UpToDate {
        version: SemVer,
    },
    NoPublishedReleases,
    Available {
        release: AppUpdateRelease,
    },
    Downloading {
        release: AppUpdateRelease,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        percent: Option<u8>,
        stage: UpdateDownloadStage,
        cancel: CancellationToken,
    },
    ReadyToInstall {
        release: AppUpdateRelease,
        prepared: PreparedUpdate,
    },
    Installing {
        release: AppUpdateRelease,
    },
    Error {
        message: String,
        release: Option<AppUpdateRelease>,
    },
}

/// Visual tone for the compact top-bar update notification pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePillTone {
    Checking,
    Available,
    Downloading,
    Ready,
    Error,
}

/// Compact summary rendered in the top bar when an update check/download/install is active.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdatePillSummary {
    pub label: Option<String>,
    pub tooltip: String,
    pub tone: UpdatePillTone,
    pub show_dot: bool,
    pub progress: Option<f32>,
}

/// Returns `true` when background automatic update checks may start without clobbering active UI.
pub const fn can_auto_check_in_state(state: &AppUpdateState) -> bool {
    matches!(
        state,
        AppUpdateState::Idle
            | AppUpdateState::UpToDate { .. }
            | AppUpdateState::NoPublishedReleases
            | AppUpdateState::Error { release: None, .. }
    )
}

#[cfg(any(feature = "gui", test))]
#[derive(Debug)]
enum DownloadChannelItem {
    Progress(UpdateDownloadProgress),
    Done(Box<CoreResult<PreparedUpdate>>),
    Disconnected,
}

#[cfg(any(feature = "gui", test))]
struct DownloadChannelState {
    latest_progress: Option<UpdateDownloadProgress>,
    done: Option<Box<CoreResult<PreparedUpdate>>>,
    closed: bool,
    waker: Option<Waker>,
}

#[cfg(any(feature = "gui", test))]
struct DownloadSender {
    state: Arc<Mutex<DownloadChannelState>>,
}

#[cfg(any(feature = "gui", test))]
struct DownloadReceiver {
    state: Arc<Mutex<DownloadChannelState>>,
}

#[cfg(any(feature = "gui", test))]
fn download_channel() -> (DownloadSender, DownloadReceiver) {
    let state = Arc::new(Mutex::new(DownloadChannelState {
        latest_progress: None,
        done: None,
        closed: false,
        waker: None,
    }));
    (
        DownloadSender {
            state: Arc::clone(&state),
        },
        DownloadReceiver { state },
    )
}

#[cfg(any(feature = "gui", test))]
impl DownloadSender {
    fn send_progress(&self, progress: UpdateDownloadProgress) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.latest_progress = Some(progress);
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn send_done(&self, result: CoreResult<PreparedUpdate>) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.done = Some(Box::new(result));
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

#[cfg(any(feature = "gui", test))]
impl Drop for DownloadSender {
    fn drop(&mut self) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.closed = true;
            guard.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

#[cfg(any(feature = "gui", test))]
impl DownloadReceiver {
    fn recv(&self) -> impl Future<Output = DownloadChannelItem> + '_ {
        std::future::poll_fn(|cx| {
            let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(done) = guard.done.take() {
                return Poll::Ready(DownloadChannelItem::Done(done));
            }
            if let Some(progress) = guard.latest_progress.take() {
                return Poll::Ready(DownloadChannelItem::Progress(progress));
            }
            if guard.closed {
                return Poll::Ready(DownloadChannelItem::Disconnected);
            }
            guard.waker = Some(cx.waker().clone());
            Poll::Pending
        })
    }
}

#[cfg(any(feature = "gui", test))]
fn format_download_spawn_error(err: &std::io::Error, loc: Locale) -> String {
    if loc == Locale::Tr {
        format!("Güncelleme indirme iş parçacığı başlatılamadı: {err}")
    } else {
        format!("Failed to start update download thread: {err}")
    }
}

#[cfg(any(feature = "gui", test))]
fn format_download_disconnected_error(loc: Locale) -> String {
    if loc == Locale::Tr {
        "Güncelleme indirme işlemi beklenmedik şekilde sonlandı. Lütfen tekrar deneyin.".to_string()
    } else {
        "The update download terminated unexpectedly. Please try again.".to_string()
    }
}

/// Computes a smooth 0.0..=1.0 progress ratio across download + verification + extraction stages.
pub fn download_stage_progress_ratio(stage: UpdateDownloadStage, percent: Option<u8>) -> f32 {
    match stage {
        UpdateDownloadStage::Downloading => {
            (f32::from(percent.unwrap_or(0)) / 100.0).clamp(0.0, 0.92)
        }
        UpdateDownloadStage::VerifyingChecksum => 0.95,
        UpdateDownloadStage::Extracting => 0.98,
        UpdateDownloadStage::VerifyingSignature => 0.99,
    }
}

/// Single source of truth for localized `UpdateDownloadStage` status copy across the top-bar
/// pill, application menu, status summary, and update modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadStageTextStyle {
    Pill,
    Menu,
    Summary,
    #[cfg(feature = "gui")]
    Modal,
}

fn format_download_stage_text(
    stage: UpdateDownloadStage,
    style: DownloadStageTextStyle,
    version: Option<&SemVer>,
    transferred: Option<&str>,
    percent: Option<u8>,
    is_tr: bool,
) -> String {
    let ver = version.map_or_else(String::new, ToString::to_string);
    let pick = |tr: &'static str, en: &'static str| if is_tr { tr } else { en }.to_string();
    match (stage, style) {
        (UpdateDownloadStage::Downloading, DownloadStageTextStyle::Pill) => {
            percent.map_or_else(|| pick("İndiriliyor", "Updating"), |p| format!("{p}%"))
        }
        (UpdateDownloadStage::Downloading, DownloadStageTextStyle::Menu) => percent.map_or_else(
            || pick("Güncelleme İndiriliyor…", "Downloading Update…"),
            |p| {
                if is_tr {
                    format!("Güncelleme İndiriliyor ({p}%)…")
                } else {
                    format!("Downloading Update ({p}%)…")
                }
            },
        ),
        (UpdateDownloadStage::Downloading, DownloadStageTextStyle::Summary) => {
            let (pct, bytes) = (percent.unwrap_or(0), transferred.unwrap_or_default());
            if is_tr {
                format!("v{ver} indiriliyor ({bytes} · {pct}%)")
            } else {
                format!("Downloading v{ver} ({bytes} · {pct}%)")
            }
        }
        #[cfg(feature = "gui")]
        (UpdateDownloadStage::Downloading, DownloadStageTextStyle::Modal) => {
            let (pct, bytes) = (percent.unwrap_or(0), transferred.unwrap_or_default());
            if is_tr {
                format!("GitRust v{ver} indiriliyor ({bytes} · {pct}%)")
            } else {
                format!("Downloading GitRust v{ver} ({bytes} · {pct}%)")
            }
        }
        (UpdateDownloadStage::VerifyingChecksum, DownloadStageTextStyle::Pill) => {
            pick("Doğrulanıyor", "Verifying")
        }
        (UpdateDownloadStage::VerifyingChecksum, DownloadStageTextStyle::Menu) => {
            pick("SHA-256 Doğrulanıyor…", "Verifying SHA-256…")
        }
        (UpdateDownloadStage::VerifyingChecksum, DownloadStageTextStyle::Summary) => {
            if is_tr {
                format!("v{ver} SHA-256 bütünlüğü doğrulanıyor...")
            } else {
                format!("Verifying SHA-256 digest for v{ver}...")
            }
        }
        #[cfg(feature = "gui")]
        (UpdateDownloadStage::VerifyingChecksum, DownloadStageTextStyle::Modal) => pick(
            "Paket SHA-256 bütünlüğü doğrulanıyor…",
            "Verifying package SHA-256 integrity…",
        ),
        (UpdateDownloadStage::Extracting, DownloadStageTextStyle::Pill) => {
            pick("Açılıyor", "Extracting")
        }
        (UpdateDownloadStage::Extracting, DownloadStageTextStyle::Menu) => {
            pick("Güncelleme Hazırlanıyor…", "Preparing Update…")
        }
        (UpdateDownloadStage::Extracting, DownloadStageTextStyle::Summary) => {
            if is_tr {
                format!("v{ver} kurulum paketi hazırlanıyor...")
            } else {
                format!("Preparing v{ver} package...")
            }
        }
        #[cfg(feature = "gui")]
        (UpdateDownloadStage::Extracting, DownloadStageTextStyle::Modal) => pick(
            "Güncelleme paketi hazırlanıyor…",
            "Preparing update package…",
        ),
        (UpdateDownloadStage::VerifyingSignature, DownloadStageTextStyle::Pill) => {
            pick("İmza…", "Signing…")
        }
        (UpdateDownloadStage::VerifyingSignature, DownloadStageTextStyle::Menu) => {
            pick("İmza Doğrulanıyor…", "Verifying Signature…")
        }
        (UpdateDownloadStage::VerifyingSignature, DownloadStageTextStyle::Summary) => {
            if is_tr {
                format!("v{ver} dijital imzası doğrulanıyor...")
            } else {
                format!("Verifying code signature for v{ver}...")
            }
        }
        #[cfg(feature = "gui")]
        (UpdateDownloadStage::VerifyingSignature, DownloadStageTextStyle::Modal) => {
            pick("Dijital imza doğrulanıyor…", "Verifying code signature…")
        }
    }
}

fn format_transferred_bytes(downloaded_bytes: u64, total_bytes: Option<u64>) -> String {
    match total_bytes {
        Some(total) => format!(
            "{} / {}",
            format_update_bytes(downloaded_bytes),
            format_update_bytes(total)
        ),
        None => format_update_bytes(downloaded_bytes),
    }
}

/// Produces the top-bar update badge summary (returns `None` when completely quiet/up-to-date).
#[allow(clippy::too_many_lines)]
pub fn update_pill_summary(state: &AppUpdateState, locale: Locale) -> Option<UpdatePillSummary> {
    let is_tr = locale == Locale::Tr;
    match state {
        AppUpdateState::Idle
        | AppUpdateState::UpToDate { .. }
        | AppUpdateState::NoPublishedReleases
        | AppUpdateState::Checking { manual: false }
        | AppUpdateState::Error { release: None, .. } => None,
        AppUpdateState::Checking { manual: true } => Some(UpdatePillSummary {
            label: Some(
                if is_tr {
                    "Denetleniyor…"
                } else {
                    "Checking…"
                }
                .to_string(),
            ),
            tooltip: if is_tr {
                "GitHub Releases denetleniyor — ayrıntılar için tıklayın"
            } else {
                "Checking GitHub Releases — click for details"
            }
            .to_string(),
            tone: UpdatePillTone::Checking,
            show_dot: false,
            progress: None,
        }),
        AppUpdateState::Available { release } => Some(UpdatePillSummary {
            label: Some(format!("v{}", release.version)),
            tooltip: if is_tr {
                format!(
                    "Yeni sürüm v{} mevcut — güncellemek için tıklayın",
                    release.version
                )
            } else {
                format!(
                    "GitRust v{} is available — click to review & update",
                    release.version
                )
            },
            tone: UpdatePillTone::Available,
            show_dot: true,
            progress: None,
        }),
        AppUpdateState::Downloading {
            release,
            percent,
            stage,
            ..
        } => {
            let ratio = download_stage_progress_ratio(*stage, *percent);
            let label = format_download_stage_text(
                *stage,
                DownloadStageTextStyle::Pill,
                Some(&release.version),
                None,
                *percent,
                is_tr,
            );
            let tooltip = if is_tr {
                format!(
                    "v{} indiriliyor ({label}) — ayrıntılar için tıklayın",
                    release.version
                )
            } else {
                format!(
                    "Downloading v{} ({label}) — click for details",
                    release.version
                )
            };
            Some(UpdatePillSummary {
                label: Some(label),
                tooltip,
                tone: UpdatePillTone::Downloading,
                show_dot: false,
                progress: Some(ratio),
            })
        }
        AppUpdateState::ReadyToInstall { release, prepared } => {
            let ver = &release.version;
            let label = if prepared.can_in_place_restart() {
                if is_tr { "Yeniden Başlat" } else { "Restart" }
            } else if is_tr {
                "Güncelle"
            } else {
                "Install"
            };
            let tooltip = if prepared.can_in_place_restart() {
                if is_tr {
                    format!("GitRust v{ver} hazır — yeniden başlatıp güncellemek için tıklayın")
                } else {
                    format!("GitRust v{ver} ready — click to restart and update")
                }
            } else if is_tr {
                format!("GitRust v{ver} doğrulandı — yükleyiciyi açmak için tıklayın")
            } else {
                format!("GitRust v{ver} verified — click to open installer")
            };
            Some(UpdatePillSummary {
                label: Some(label.to_string()),
                tooltip,
                tone: UpdatePillTone::Ready,
                show_dot: true,
                progress: None,
            })
        }
        AppUpdateState::Installing { release } => Some(UpdatePillSummary {
            label: Some(
                if is_tr {
                    "Yükleniyor…"
                } else {
                    "Installing…"
                }
                .to_string(),
            ),
            tooltip: if is_tr {
                format!("GitRust v{} yükleniyor…", release.version)
            } else {
                format!("Installing GitRust v{}…", release.version)
            },
            tone: UpdatePillTone::Downloading,
            show_dot: false,
            progress: None,
        }),
        AppUpdateState::Error {
            release: Some(release),
            ..
        } => Some(UpdatePillSummary {
            label: Some(
                if is_tr {
                    "Güncelleme Hatası"
                } else {
                    "Update Failed"
                }
                .to_string(),
            ),
            tooltip: if is_tr {
                format!(
                    "v{} indirmesi başarısız — tekrar denemek için tıklayın",
                    release.version
                )
            } else {
                format!("Failed to download v{} — click to retry", release.version)
            },
            tone: UpdatePillTone::Error,
            show_dot: true,
            progress: None,
        }),
    }
}

/// Dynamic menu item label shown inside the top-bar `···` overflow menu.
pub fn update_menu_label(state: &AppUpdateState, locale: Locale) -> String {
    let is_tr = locale == Locale::Tr;
    match state {
        AppUpdateState::Available { release } => {
            if is_tr {
                format!("Yeni Sürüm Mevcut (v{})…", release.version)
            } else {
                format!("Update Available (v{})…", release.version)
            }
        }
        AppUpdateState::Downloading { percent, stage, .. } => format_download_stage_text(
            *stage,
            DownloadStageTextStyle::Menu,
            None,
            None,
            *percent,
            is_tr,
        ),
        AppUpdateState::ReadyToInstall { release, prepared } => {
            if prepared.can_in_place_restart() {
                if is_tr {
                    format!("Yeniden Başlat ve Güncelle (v{})…", release.version)
                } else {
                    format!("Restart to Update (v{})…", release.version)
                }
            } else if is_tr {
                format!("Güncellemeyi Yükle (v{})…", release.version)
            } else {
                format!("Install Update (v{})…", release.version)
            }
        }
        AppUpdateState::Installing { release } => {
            if is_tr {
                format!("Güncelleme Yükleniyor (v{})…", release.version)
            } else {
                format!("Installing Update (v{})…", release.version)
            }
        }
        _ => if is_tr {
            "Güncellemeleri Denetle…"
        } else {
            "Check for Updates…"
        }
        .to_string(),
    }
}

/// Concise localized status line for the Settings panel Updates card.
#[allow(clippy::too_many_lines)]
pub fn update_status_summary(state: &AppUpdateState, locale: Locale) -> Option<String> {
    let is_tr = locale == Locale::Tr;
    match state {
        AppUpdateState::Idle => None,
        AppUpdateState::Checking { .. } => Some(
            if is_tr {
                "GitHub Releases üzerinden yeni sürüm denetleniyor..."
            } else {
                "Checking GitHub Releases for a newer version..."
            }
            .to_string(),
        ),
        AppUpdateState::UpToDate { version } => Some(if is_tr {
            format!("Güncel: v{version} şu anki en yeni sürüm.")
        } else {
            format!("Up to date: v{version} is the newest published release.")
        }),
        AppUpdateState::NoPublishedReleases => Some(
            if is_tr {
                "GitHub deposunda henüz yayınlanmış bir sürüm (Release) bulunamadı."
            } else {
                "No published GitHub Releases found yet."
            }
            .to_string(),
        ),
        AppUpdateState::Available { release } => {
            let size_part = release
                .recommended_asset
                .as_ref()
                .filter(|a| a.size_bytes > 0)
                .map_or_default(|a| format!(" · {}", format_update_bytes(a.size_bytes)));
            Some(if is_tr {
                format!("Yeni sürüm mevcut: v{}{size_part}", release.version)
            } else {
                format!("Update available: v{}{size_part}", release.version)
            })
        }
        AppUpdateState::Downloading {
            release,
            downloaded_bytes,
            total_bytes,
            percent,
            stage,
            ..
        } => {
            let transferred = format_transferred_bytes(*downloaded_bytes, *total_bytes);
            Some(format_download_stage_text(
                *stage,
                DownloadStageTextStyle::Summary,
                Some(&release.version),
                Some(&transferred),
                *percent,
                is_tr,
            ))
        }
        AppUpdateState::ReadyToInstall { release, .. } => Some(if is_tr {
            format!(
                "v{} indirildi ve SHA-256 ile doğrulandı. Kuruluma hazır.",
                release.version
            )
        } else {
            format!(
                "v{} downloaded and SHA-256 verified. Ready to install.",
                release.version
            )
        }),
        AppUpdateState::Installing { release } => Some(if is_tr {
            format!("v{} yükleniyor… Lütfen bekleyin.", release.version)
        } else {
            format!("Installing v{}… Please wait.", release.version)
        }),
        AppUpdateState::Error { message, .. } => Some(message.clone()),
    }
}

#[cfg(feature = "gui")]
impl CockpitWorkspace {
    /// Starts (or restarts) the silent background GitHub Releases auto-check loop:
    /// waits 4 seconds after launch so startup stays instant, then checks once per hour.
    pub(crate) fn restart_auto_update_loop(
        &mut self,
        check_on_start: bool,
        cx: &mut Context<Self>,
    ) {
        self.updater.auto_check_generation = self.updater.auto_check_generation.wrapping_add(1);
        let generation = self.updater.auto_check_generation;
        if !self.prefs_store.snapshot().auto_check_updates {
            return;
        }
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            if check_on_start {
                let mut keep_going = false;
                let updated = view.update(cx, |ws, cx| {
                    if ws.updater.auto_check_generation != generation
                        || !ws.prefs_store.snapshot().auto_check_updates
                    {
                        return;
                    }
                    keep_going = true;
                    ws.maybe_auto_check_updates(cx);
                });
                if updated.is_err() || !keep_going {
                    return;
                }
            }
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(AUTO_CHECK_INTERVAL_SECS))
                    .await;
                let mut keep_going = false;
                let updated = view.update(cx, |ws, cx| {
                    if ws.updater.auto_check_generation != generation
                        || !ws.prefs_store.snapshot().auto_check_updates
                    {
                        return;
                    }
                    keep_going = true;
                    ws.maybe_auto_check_updates(cx);
                });
                if updated.is_err() || !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Triggers a silent background check if auto-updates are enabled and the 1-hour cooldown elapsed.
    pub(crate) fn maybe_auto_check_updates(&mut self, cx: &mut Context<Self>) {
        let prefs = self.prefs_store.snapshot();
        if !prefs.auto_check_updates || !can_auto_check_in_state(&self.updater.state) {
            return;
        }
        let now_epoch = current_unix_secs().max(0) as u64;
        if should_auto_check(prefs.last_update_check_epoch, now_epoch) {
            self.start_update_check(false, cx);
        }
    }

    /// Opens the dedicated Software Update modal and kicks off a manual check when idle.
    pub(crate) fn open_update_dialog(&mut self, cx: &mut Context<Self>) {
        if let AppUpdateState::Checking { manual } = &mut self.updater.state {
            *manual = true;
        }
        let should_check = can_auto_check_in_state(&self.updater.state);
        self.overlay = Some(ActiveOverlay::AppUpdateDialog);
        cx.notify();
        if should_check {
            self.start_update_check(true, cx);
        }
    }

    /// Queries GitHub Releases in the background for a newer release of `GitRust`.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn start_update_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if matches!(
            self.updater.state,
            AppUpdateState::Checking { .. }
                | AppUpdateState::Downloading { .. }
                | AppUpdateState::Installing { .. }
        ) {
            return;
        }
        self.updater.state = AppUpdateState::Checking { manual };
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { check_for_updates(CURRENT_APP_VERSION, DEFAULT_UPDATE_REPO_SLUG) },
                )
                .await;

            let _ = this.update(cx, |ws, cx| {
                let AppUpdateState::Checking {
                    manual: effective_manual,
                } = ws.updater.state
                else {
                    return;
                };
                let loc = active_locale();
                let now_epoch = current_unix_secs().max(0) as u64;
                match result {
                    Ok(UpdateCheckResult::UpdateAvailable {
                        latest_version,
                        tag_name,
                        release_name,
                        release_url,
                        notes,
                        published_at,
                        recommended_asset,
                        ..
                    }) => {
                        let prefs = ws.prefs_store.update(|p| {
                            p.last_update_check_epoch = Some(now_epoch);
                        });
                        let ver_str = latest_version.to_string();
                        if !effective_manual
                            && prefs.skipped_update_version.as_deref() == Some(ver_str.as_str())
                        {
                            ws.updater.state = AppUpdateState::Idle;
                        } else {
                            let release = AppUpdateRelease {
                                version: latest_version.clone(),
                                tag_name,
                                release_name,
                                release_url,
                                notes,
                                published_at,
                                recommended_asset,
                            };
                            ws.updater.state = AppUpdateState::Available { release };
                            let msg = if loc == Locale::Tr {
                                format!("Yeni GitRust sürümü mevcut: v{latest_version}")
                            } else {
                                format!("GitRust v{latest_version} is available")
                            };
                            ws.status_bar.update(cx, |bar, cx| {
                                bar.push_notice(NoticeLevel::Info, msg, cx);
                            });
                        }
                    }
                    Ok(UpdateCheckResult::UpToDate { latest_version, .. }) => {
                        let _ = ws.prefs_store.update(|p| {
                            p.last_update_check_epoch = Some(now_epoch);
                        });
                        ws.updater.state = if effective_manual {
                            let msg = if loc == Locale::Tr {
                                format!("GitRust güncel (v{latest_version})")
                            } else {
                                format!("GitRust is up to date (v{latest_version})")
                            };
                            ws.status_bar.update(cx, |bar, cx| {
                                bar.push_notice(NoticeLevel::Success, msg, cx);
                            });
                            AppUpdateState::UpToDate {
                                version: latest_version,
                            }
                        } else {
                            AppUpdateState::Idle
                        };
                    }
                    Ok(UpdateCheckResult::NoPublishedReleases { .. }) => {
                        let _ = ws.prefs_store.update(|p| {
                            p.last_update_check_epoch = Some(now_epoch);
                        });
                        ws.updater.state = if effective_manual {
                            AppUpdateState::NoPublishedReleases
                        } else {
                            AppUpdateState::Idle
                        };
                    }
                    Err(err) => {
                        ws.updater.state = if effective_manual {
                            let msg = err.user_message(loc);
                            ws.status_bar.update(cx, |bar, cx| {
                                bar.push_notice(NoticeLevel::Warning, msg.clone(), cx);
                            });
                            AppUpdateState::Error {
                                message: msg,
                                release: None,
                            }
                        } else {
                            // Never disturb the user when offline during silent background checks.
                            AppUpdateState::Idle
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts a cancellable, SHA-256 verified background download for `release`.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn start_update_download(
        &mut self,
        release: AppUpdateRelease,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.updater.state, AppUpdateState::Downloading { .. }) {
            return;
        }
        let loc = active_locale();
        let Some(asset) = release.recommended_asset.clone() else {
            let msg = if loc == Locale::Tr {
                "Bu sürümde mevcut işletim sistemi için kurulum paketi bulunamadı. GitHub Releases sayfasından manuel indirebilirsiniz."
            } else {
                "No installer package found for this platform in this release. You can download manually from GitHub Releases."
            };
            self.updater.state = AppUpdateState::Error {
                message: msg.to_string(),
                release: Some(release),
            };
            cx.notify();
            return;
        };

        self.updater.download_generation = self.updater.download_generation.wrapping_add(1);
        let generation = self.updater.download_generation;

        let cancel = CancellationToken::new();
        let total_hint = (asset.size_bytes > 0).then_some(asset.size_bytes);
        let (tx, rx) = download_channel();
        let rel_for_thread = release.clone();
        let cancel_for_thread = cancel.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("gitrust-update-download".to_string())
            .spawn(move || {
                let res = default_updates_cache_dir().and_then(|cache_root| {
                    download_and_prepare_update(
                        &rel_for_thread.version,
                        &rel_for_thread.tag_name,
                        &rel_for_thread.release_url,
                        &asset,
                        &cache_root,
                        Some(&cancel_for_thread),
                        &mut |progress| {
                            tx.send_progress(progress);
                        },
                    )
                });
                tx.send_done(res);
            })
        {
            let msg = format_download_spawn_error(&err, loc);
            self.updater.state = AppUpdateState::Error {
                message: msg.clone(),
                release: Some(release),
            };
            self.status_bar.update(cx, |bar, cx| {
                bar.push_notice(NoticeLevel::Error, msg, cx);
            });
            cx.notify();
            return;
        }

        self.updater.state = AppUpdateState::Downloading {
            release: release.clone(),
            downloaded_bytes: 0,
            total_bytes: total_hint,
            percent: Some(0),
            stage: UpdateDownloadStage::Downloading,
            cancel: cancel.clone(),
        };
        cx.notify();

        cx.spawn(async move |this, cx| {
            loop {
                match rx.recv().await {
                    DownloadChannelItem::Progress(progress) => {
                        let mut keep_going = false;
                        let ok = this.update(cx, |ws, cx| {
                            if ws.updater.download_generation != generation {
                                return;
                            }
                            if let AppUpdateState::Downloading {
                                downloaded_bytes,
                                total_bytes,
                                percent,
                                stage,
                                ..
                            } = &mut ws.updater.state
                            {
                                *downloaded_bytes = progress.downloaded_bytes;
                                *total_bytes = progress.total_bytes;
                                *percent = progress.percent;
                                *stage = progress.stage;
                                keep_going = true;
                                cx.notify();
                            }
                        });
                        if ok.is_err() || !keep_going {
                            break;
                        }
                    }
                    DownloadChannelItem::Done(result) => {
                        let _ = this.update(cx, |ws, cx| {
                            if ws.updater.download_generation != generation {
                                return;
                            }
                            let loc = active_locale();
                            match *result {
                                Ok(prepared) => {
                                    let ver = release.version.clone();
                                    ws.updater.state = AppUpdateState::ReadyToInstall {
                                        release: release.clone(),
                                        prepared,
                                    };
                                    let msg = if loc == Locale::Tr {
                                        format!(
                                            "GitRust v{ver} indirildi ve SHA-256 doğrulamasından geçti."
                                        )
                                    } else {
                                        format!(
                                            "GitRust v{ver} downloaded and verified via SHA-256."
                                        )
                                    };
                                    ws.status_bar.update(cx, |bar, cx| {
                                        bar.push_notice(NoticeLevel::Success, msg, cx);
                                    });
                                }
                                Err(CoreError::Cancelled { .. }) => {
                                    ws.updater.state = AppUpdateState::Available {
                                        release: release.clone(),
                                    };
                                }
                                Err(err) => {
                                    if cancel.is_cancelled() {
                                        ws.updater.state = AppUpdateState::Available {
                                            release: release.clone(),
                                        };
                                    } else {
                                        let msg = err.user_message(loc);
                                        ws.updater.state = AppUpdateState::Error {
                                            message: msg.clone(),
                                            release: Some(release.clone()),
                                        };
                                        ws.status_bar.update(cx, |bar, cx| {
                                            bar.push_notice(NoticeLevel::Error, msg, cx);
                                        });
                                    }
                                }
                            }
                            cx.notify();
                        });
                        break;
                    }
                    DownloadChannelItem::Disconnected => {
                        let _ = this.update(cx, |ws, cx| {
                            if ws.updater.download_generation != generation {
                                return;
                            }
                            let loc = active_locale();
                            if cancel.is_cancelled() {
                                ws.updater.state = AppUpdateState::Available {
                                    release: release.clone(),
                                };
                            } else {
                                let msg = format_download_disconnected_error(loc);
                                ws.updater.state = AppUpdateState::Error {
                                    message: msg.clone(),
                                    release: Some(release.clone()),
                                };
                                ws.status_bar.update(cx, |bar, cx| {
                                    bar.push_notice(NoticeLevel::Error, msg, cx);
                                });
                            }
                            cx.notify();
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    /// Cancels an active update download and returns to the Available view.
    pub(crate) fn cancel_update_download(&mut self, cx: &mut Context<Self>) {
        if let AppUpdateState::Downloading {
            cancel, release, ..
        } = &self.updater.state
        {
            self.updater.download_generation = self.updater.download_generation.wrapping_add(1);
            cancel.cancel();
            self.updater.state = AppUpdateState::Available {
                release: release.clone(),
            };
            cx.notify();
        }
    }

    /// Marks `version` as skipped so silent background checks won't prompt for it again.
    pub(crate) fn skip_update_version(&mut self, version: &str, cx: &mut Context<Self>) {
        let loc = active_locale();
        let ver_owned = version.to_string();
        let _ = self.prefs_store.update(|p| {
            p.skipped_update_version = Some(ver_owned);
        });
        self.updater.download_generation = self.updater.download_generation.wrapping_add(1);
        self.updater.state = AppUpdateState::Idle;
        self.clear_overlay();
        let msg = if loc == Locale::Tr {
            format!(
                "v{version} sürümü atlandı. İstediğiniz zaman Ayarlar'dan yeniden denetleyebilirsiniz."
            )
        } else {
            format!("Skipped v{version}. You can check manually anytime from Settings.")
        };
        self.status_bar.update(cx, |bar, cx| {
            bar.push_notice(NoticeLevel::Info, msg, cx);
        });
        cx.notify();
    }

    /// Applies the verified update package (relaunching atomically or opening the native installer).
    pub(crate) fn install_prepared_update(&mut self, cx: &mut Context<Self>) {
        let AppUpdateState::ReadyToInstall { release, prepared } = &self.updater.state else {
            return;
        };
        let release = release.clone();
        let prepared = prepared.clone();
        self.clear_overlay();
        self.updater.state = AppUpdateState::Installing {
            release: release.clone(),
        };
        cx.notify();

        let _ = self.prefs_store.flush();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { apply_downloaded_update(&prepared) })
                .await;

            let _ = this.update(cx, |ws, cx| {
                let loc = active_locale();
                match outcome {
                    Ok(UpdateInstallAction::RestartNow) => {
                        cx.quit();
                    }
                    Ok(UpdateInstallAction::OpenedInstaller) => {
                        ws.updater.state = AppUpdateState::Idle;
                        let msg = if loc == Locale::Tr {
                            "Doğrulanmış kurulum paketi açıldı. Kurulumu tamamlamak için yönergeleri izleyin."
                        } else {
                            "Verified update installer opened. Follow the installer prompts to finish updating."
                        };
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(NoticeLevel::Success, msg, cx);
                        });
                    }
                    Err(err) => {
                        let msg = err.user_message(loc);
                        ws.updater.state = AppUpdateState::Error {
                            message: msg.clone(),
                            release: Some(release),
                        };
                        ws.overlay = Some(ActiveOverlay::AppUpdateDialog);
                        ws.status_bar.update(cx, |bar, cx| {
                            bar.push_notice(NoticeLevel::Error, msg, cx);
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Toggles automatic background update checks and restarts or stops the hourly loop.
    pub(crate) fn toggle_auto_check_updates(&mut self, cx: &mut Context<Self>) {
        let next = !self.prefs_store.snapshot().auto_check_updates;
        let _ = self.prefs_store.update(|p| {
            p.auto_check_updates = next;
        });
        self.restart_auto_update_loop(false, cx);
        cx.notify();
    }

    /// Renders the compact top-bar notification/progress pill when an update event is active.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_top_bar_update_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let locale = active_locale();
        let info = update_pill_summary(&self.updater.state, locale)?;
        let palette = active_palette();

        let (bg, border, fg, dot_color) = match info.tone {
            UpdatePillTone::Checking => (
                palette.card.gpui(),
                palette.border.gpui(),
                palette.muted.gpui(),
                palette.primary.gpui(),
            ),
            UpdatePillTone::Available => (
                palette.select_soft.gpui(),
                palette.active_border.gpui(),
                palette.primary.gpui(),
                palette.warning.gpui(),
            ),
            UpdatePillTone::Downloading => (
                palette.select_soft.gpui(),
                palette.active_border.gpui(),
                palette.primary.gpui(),
                palette.primary.gpui(),
            ),
            UpdatePillTone::Ready => (
                palette.card.gpui(),
                palette.success.gpui(),
                palette.success.gpui(),
                palette.success.gpui(),
            ),
            UpdatePillTone::Error => (
                palette.card.gpui(),
                palette.danger.gpui(),
                palette.danger.gpui(),
                palette.danger.gpui(),
            ),
        };

        let status_bar = self.status_bar.clone();
        let tooltip = info.tooltip.clone();

        Some(
            div()
                .id("top-bar-update-pill")
                .h(px(24.0))
                .px(px(7.0))
                .rounded(px(5.0))
                .bg(bg)
                .border_1()
                .border_color(border)
                .hover(|s| s.bg(palette.hover.gpui()))
                .flex()
                .items_center()
                .gap(px(5.0))
                .cursor_pointer()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .on_hover(move |hovered, _, cx| {
                    let hint = hovered.then(|| tooltip.clone());
                    status_bar.update(cx, |bar, cx| bar.set_hover_hint(hint, cx));
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_update_dialog(cx);
                }))
                .child(
                    div()
                        .relative()
                        .w(px(13.0))
                        .h(px(13.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(render_ui_icon(UiIcon::Download, 12.0, fg))
                        .when(info.show_dot, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .top(px(-1.5))
                                    .right(px(-2.0))
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded(px(999.0))
                                    .bg(dot_color),
                            )
                        }),
                )
                .when_some(info.label, ParentElement::child)
                .when_some(info.progress, |el, ratio| {
                    el.child(
                        div()
                            .w(px(32.0))
                            .h(px(4.0))
                            .rounded(px(999.0))
                            .bg(palette.border_strong.gpui())
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(ratio.clamp(0.0, 1.0)))
                                    .rounded(px(999.0))
                                    .bg(dot_color),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    /// Renders the centered `AppUpdateDialog` modal overlay for checking, downloading & installing.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_app_update_dialog(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = active_palette();
        let locale = active_locale();
        let is_tr = locale == Locale::Tr;

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(render_ui_icon(
                        UiIcon::Download,
                        15.0,
                        palette.primary.gpui(),
                    ))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text.gpui())
                            .child(if is_tr {
                                "Yazılım Güncellemesi"
                            } else {
                                "Software Update"
                            }),
                    ),
            )
            .child(
                div()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .font_family(crate::theme::active_code_font())
                    .text_size(px(11.0))
                    .text_color(palette.muted.gpui())
                    .child(format!(
                        "{} v{CURRENT_APP_VERSION}",
                        if is_tr { "Mevcut" } else { "Current" }
                    )),
            );

        let body = match &self.updater.state {
            AppUpdateState::Idle | AppUpdateState::Checking { .. } => {
                Self::render_update_checking_body(is_tr, cx)
            }
            AppUpdateState::UpToDate { version } => {
                Self::render_update_uptodate_body(version, is_tr, cx)
            }
            AppUpdateState::NoPublishedReleases => Self::render_update_no_releases_body(is_tr, cx),
            AppUpdateState::Available { release } => {
                Self::render_update_available_body(release, is_tr, cx)
            }
            AppUpdateState::Downloading {
                release,
                downloaded_bytes,
                total_bytes,
                percent,
                stage,
                ..
            } => Self::render_update_downloading_body(
                release,
                *downloaded_bytes,
                *total_bytes,
                *percent,
                *stage,
                is_tr,
                cx,
            ),
            AppUpdateState::ReadyToInstall { release, prepared } => {
                Self::render_update_ready_body(release, prepared, is_tr, cx)
            }
            AppUpdateState::Installing { release } => {
                Self::render_update_installing_body(release, is_tr, cx)
            }
            AppUpdateState::Error { message, release } => {
                Self::render_update_error_body(message, release.as_ref(), is_tr, cx)
            }
        };

        div()
            .id("app-update-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::rgba(0x00_00_00_78))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_overlay(cx);
                }),
            )
            .child(
                div()
                    .id("app-update-modal-card")
                    .w(px(500.0))
                    .p(px(16.0))
                    .rounded(px(9.0))
                    .bg(palette.popup.gpui())
                    .border_1()
                    .border_color(palette.border_strong.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(header)
                    .child(body),
            )
            .into_any_element()
    }

    fn render_update_installing_body(
        release: &AppUpdateRelease,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = active_palette();
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(16.0))
                    .rounded(px(7.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_ui_icon(
                        UiIcon::Download,
                        14.0,
                        palette.primary.gpui(),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .child(if is_tr {
                                format!(
                                    "GitRust v{} yükleniyor… Kurulum tamamlanırken lütfen bekleyin.",
                                    release.version
                                )
                            } else {
                                format!(
                                    "Installing GitRust v{}… Please wait while installation finishes.",
                                    release.version
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .child(update_modal_button(
                        "upd-installing-hide",
                        if is_tr { "Arka Plana Al" } else { "Hide" },
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.close_overlay(cx);
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_update_checking_body(is_tr: bool, cx: &mut Context<Self>) -> AnyElement {
        let palette = active_palette();
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(16.0))
                    .rounded(px(7.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_ui_icon(
                        UiIcon::Refresh,
                        14.0,
                        palette.primary.gpui(),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text.gpui())
                            .child(if is_tr {
                                "GitHub Releases üzerinden en son sürüm denetleniyor…"
                            } else {
                                "Checking GitHub Releases for the latest version…"
                            }),
                    ),
            )
            .child(div().flex().justify_end().child(update_modal_button(
                "upd-close-checking",
                if is_tr { "Kapat" } else { "Close" },
                false,
                cx.listener(|this, _, _, cx| {
                    this.close_overlay(cx);
                }),
            )))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_update_status_body(
        recheck_id: &'static str,
        releases_id: &'static str,
        done_id: &'static str,
        border_color: gpui::Rgba,
        icon: Option<(UiIcon, gpui::Rgba)>,
        title: &'static str,
        title_color: gpui::Rgba,
        title_weight: FontWeight,
        description: String,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = active_palette();
        let releases_url = releases_page_url(DEFAULT_UPDATE_REPO_SLUG);
        let heading: AnyElement = if let Some((ui_icon, icon_color)) = icon {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(render_ui_icon(ui_icon, 14.0, icon_color))
                .child(
                    div()
                        .text_xs()
                        .font_weight(title_weight)
                        .text_color(title_color)
                        .child(title),
                )
                .into_any_element()
        } else {
            div()
                .text_xs()
                .font_weight(title_weight)
                .text_color(title_color)
                .child(title)
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(14.0))
                    .rounded(px(7.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(heading)
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted.gpui())
                            .child(description),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(update_modal_button(
                                recheck_id,
                                if is_tr {
                                    "Tekrar Denetle"
                                } else {
                                    "Check Again"
                                },
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.start_update_check(true, cx);
                                }),
                            ))
                            .child(update_modal_button(
                                releases_id,
                                "GitHub Releases ↗",
                                false,
                                cx.listener(move |_, _, _, cx| {
                                    Self::open_url_async(releases_url.clone(), cx);
                                }),
                            )),
                    )
                    .child(update_modal_button(
                        done_id,
                        if is_tr { "Tamam" } else { "Done" },
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.close_overlay(cx);
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_update_uptodate_body(
        version: &SemVer,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = active_palette();
        let description = if is_tr {
            format!(
                "Kullandığınız v{CURRENT_APP_VERSION} sürümü en son yayınlanan sürüm (v{version})."
            )
        } else {
            format!(
                "You are running v{CURRENT_APP_VERSION}, the latest release available (v{version})."
            )
        };
        Self::render_update_status_body(
            "upd-recheck-uptodate",
            "upd-open-releases-uptodate",
            "upd-done-uptodate",
            palette.success.gpui(),
            Some((UiIcon::Check, palette.success.gpui())),
            if is_tr {
                "GitRust güncel"
            } else {
                "GitRust is up to date"
            },
            palette.success.gpui(),
            FontWeight::BOLD,
            description,
            is_tr,
            cx,
        )
    }

    fn render_update_no_releases_body(is_tr: bool, cx: &mut Context<Self>) -> AnyElement {
        let palette = active_palette();
        let description = if is_tr {
            format!(
                "GitHub ({DEFAULT_UPDATE_REPO_SLUG}) deposunda henüz yayınlanmış bir Release yok. Yeni bir sürüm etiketi (örn. v0.1.1) yayınlandığında burada otomatik olarak görünecektir."
            )
        } else {
            format!(
                "No published Release exists yet on GitHub ({DEFAULT_UPDATE_REPO_SLUG}). Once a version tag (e.g. v0.1.1) is published, updates will appear here automatically."
            )
        };
        Self::render_update_status_body(
            "upd-recheck-empty",
            "upd-open-releases-empty",
            "upd-done-empty",
            palette.border.gpui(),
            None,
            if is_tr {
                "Henüz yayınlanmış bir sürüm bulunamadı"
            } else {
                "No published releases found yet"
            },
            palette.text.gpui(),
            FontWeight::SEMIBOLD,
            description,
            is_tr,
            cx,
        )
    }

    #[allow(clippy::too_many_lines)]
    fn render_update_available_body(
        release: &AppUpdateRelease,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = active_palette();
        let release_for_dl = release.clone();
        let skip_ver = release.version.to_string();
        let release_url = if release.release_url.trim().is_empty() {
            releases_page_url(DEFAULT_UPDATE_REPO_SLUG)
        } else {
            release.release_url.clone()
        };
        let release_url_fallback = release_url.clone();

        let can_verified_download = release
            .recommended_asset
            .as_ref()
            .is_some_and(|a| a.sha256.is_some());

        let asset_subtitle = match release.recommended_asset.as_ref() {
            Some(asset) if asset.sha256.is_some() => {
                let sz = if asset.size_bytes > 0 {
                    format!(" · {}", format_update_bytes(asset.size_bytes))
                } else {
                    String::new()
                };
                if is_tr {
                    format!("Paket: {}{sz} · SHA-256 doğrulamalı", asset.name)
                } else {
                    format!("Package: {}{sz} · SHA-256 verified", asset.name)
                }
            }
            Some(asset) => {
                if is_tr {
                    format!(
                        "Paket: {} (SHA-256 özeti eklenmemiş — GitHub'dan manuel indirin)",
                        asset.name
                    )
                } else {
                    format!(
                        "Package: {} (missing SHA-256 digest — download manually on GitHub)",
                        asset.name
                    )
                }
            }
            None => {
                if is_tr {
                    "Bu sürümde mevcut platform için hazır paket bulunamadı; GitHub'dan indirebilirsiniz."
                        .to_string()
                } else {
                    "No prebuilt package for this platform was attached; download manually from GitHub."
                        .to_string()
                }
            }
        };

        let notes_element: AnyElement = if release.notes.trim().is_empty() {
            div()
                .text_xs()
                .text_color(palette.muted.gpui())
                .child(if is_tr {
                    "Bu sürüm için sürüm notu eklenmemiş."
                } else {
                    "No release notes provided for this version."
                })
                .into_any_element()
        } else {
            let doc =
                gitrust_core::markdown::parse_document(&release.notes, palette.resolved.is_dark());
            let follow: crate::components::markdown_preview::FollowLink =
                std::rc::Rc::new(|href: &str, _window, cx| {
                    if href.starts_with("https://") || href.starts_with("http://") {
                        let url = href.to_string();
                        cx.background_executor()
                            .spawn(async move {
                                let _ = gitrust_core::open_url_in_browser(&url);
                            })
                            .detach();
                    }
                });
            crate::components::markdown_preview::render_markdown_static(&doc, &follow)
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(7.0))
                    .bg(palette.select_soft.gpui())
                    .border_1()
                    .border_color(palette.active_border.gpui())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.primary.gpui())
                                    .child(if is_tr {
                                        format!("Yeni Sürüm Mevcut: v{}", release.version)
                                    } else {
                                        format!("GitRust v{} is available", release.version)
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.muted.gpui())
                                    .child(asset_subtitle),
                            ),
                    )
                    .child(
                        div()
                            .id("upd-open-release-link")
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(palette.card.gpui())
                            .border_1()
                            .border_color(palette.border.gpui())
                            .hover(|s| s.bg(palette.hover.gpui()))
                            .text_size(px(11.0))
                            .text_color(palette.primary.gpui())
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                Self::open_url_async(release_url.clone(), cx);
                            }))
                            .child(if is_tr { "GitHub ↗" } else { "Release ↗" }),
                    ),
            )
            .child(
                div()
                    .id("upd-release-notes-scroll")
                    .max_h(px(210.0))
                    .overflow_y_scroll()
                    .px(px(10.0))
                    .py(px(9.0))
                    .rounded(px(7.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .child(notes_element),
            )
            .child(
                div()
                    .pt(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(update_modal_button(
                        "upd-skip-ver",
                        if is_tr {
                            "Bu Sürümü Atla"
                        } else {
                            "Skip This Version"
                        },
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.skip_update_version(&skip_ver, cx);
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(update_modal_button(
                                "upd-later-btn",
                                if is_tr { "Daha Sonra" } else { "Later" },
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.close_overlay(cx);
                                }),
                            ))
                            .child(if can_verified_download {
                                update_modal_button(
                                    "upd-start-download",
                                    if is_tr {
                                        "İndir ve Doğrula"
                                    } else {
                                        "Download Update"
                                    },
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.start_update_download(release_for_dl.clone(), cx);
                                    }),
                                )
                            } else {
                                update_modal_button(
                                    "upd-open-manual-dl",
                                    if is_tr {
                                        "GitHub'dan İndir ↗"
                                    } else {
                                        "Download on GitHub ↗"
                                    },
                                    true,
                                    cx.listener(move |_, _, _, cx| {
                                        Self::open_url_async(release_url_fallback.clone(), cx);
                                    }),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn render_update_downloading_body(
        release: &AppUpdateRelease,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        percent: Option<u8>,
        stage: UpdateDownloadStage,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = active_palette();
        let ratio = download_stage_progress_ratio(stage, percent);
        let transferred = format_transferred_bytes(downloaded_bytes, total_bytes);
        let stage_label = format_download_stage_text(
            stage,
            DownloadStageTextStyle::Modal,
            Some(&release.version),
            Some(&transferred),
            percent,
            is_tr,
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(14.0))
                    .rounded(px(7.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.border.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text.gpui())
                            .child(stage_label),
                    )
                    .child(
                        div()
                            .h(px(7.0))
                            .w_full()
                            .rounded(px(999.0))
                            .bg(palette.border.gpui())
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(ratio))
                                    .rounded(px(999.0))
                                    .bg(palette.primary.gpui()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.subtle.gpui())
                            .child(if is_tr {
                                "Bu pencereyi kapatıp çalışmaya devam edebilirsiniz; ilerleme üst çubukta görünmeye devam eder."
                            } else {
                                "You may close this dialog and keep working; download progress stays visible in the top bar."
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(update_modal_button(
                        "upd-cancel-dl",
                        if is_tr { "İptal Et" } else { "Cancel" },
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.cancel_update_download(cx);
                        }),
                    ))
                    .child(update_modal_button(
                        "upd-hide-dl",
                        if is_tr {
                            "Arka Planda Devam Et"
                        } else {
                            "Continue in Background"
                        },
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.close_overlay(cx);
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_update_ready_body(
        release: &AppUpdateRelease,
        prepared: &PreparedUpdate,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = active_palette();
        let in_place = prepared.can_in_place_restart();
        let ver = &release.version;
        let desc = if in_place {
            if is_tr {
                format!(
                    "GitRust v{ver} indirildi ve SHA-256 doğrulamasından geçti. Aşağıdaki düğmeye bastığınızda uygulama güncellenip otomatik olarak yeniden başlatılacaktır."
                )
            } else {
                format!(
                    "GitRust v{ver} has been downloaded and verified via SHA-256. Click below to finish updating and relaunch automatically."
                )
            }
        } else if is_tr {
            format!(
                "GitRust v{ver} ({}) indirildi ve SHA-256 ile doğrulandı. Yükleyiciyi/paketi açmak için aşağıdaki düğmeye basın.",
                prepared.asset_name
            )
        } else {
            format!(
                "GitRust v{ver} ({}) has been downloaded and verified via SHA-256. Click below to launch the installer.",
                prepared.asset_name
            )
        };
        let primary_label = if in_place {
            if is_tr {
                "Yeniden Başlat ve Güncelle"
            } else {
                "Restart & Update Now"
            }
        } else if is_tr {
            "Yükleyiciyi Aç"
        } else {
            "Open Installer"
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(14.0))
                    .rounded(px(7.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.success.gpui())
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(render_ui_icon(UiIcon::Check, 14.0, palette.success.gpui()))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.success.gpui())
                                    .child(if is_tr {
                                        format!("v{ver} Kuruluma Hazır")
                                    } else {
                                        format!("GitRust v{ver} is ready to install")
                                    }),
                            ),
                    )
                    .child(div().text_xs().text_color(palette.text.gpui()).child(desc)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.0))
                    .child(update_modal_button(
                        "upd-install-later",
                        if is_tr { "Daha Sonra" } else { "Later" },
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.close_overlay(cx);
                        }),
                    ))
                    .child(update_modal_button(
                        "upd-install-now",
                        primary_label,
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.install_prepared_update(cx);
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_update_error_body(
        message: &str,
        release: Option<&AppUpdateRelease>,
        is_tr: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = active_palette();
        let retry_release = release.cloned();
        let fallback_url = release
            .map(|r| r.release_url.clone())
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| releases_page_url(DEFAULT_UPDATE_REPO_SLUG));

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(12.0))
                    .rounded(px(7.0))
                    .bg(palette.card.gpui())
                    .border_1()
                    .border_color(palette.danger.gpui())
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .child(render_ui_icon(UiIcon::Warning, 14.0, palette.danger.gpui()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(palette.danger.gpui())
                            .child(message.to_string()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(update_modal_button(
                        "upd-err-manual",
                        if is_tr {
                            "Manuel İndir ↗"
                        } else {
                            "Download Manually ↗"
                        },
                        false,
                        cx.listener(move |_, _, _, cx| {
                            Self::open_url_async(fallback_url.clone(), cx);
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(update_modal_button(
                                "upd-err-close",
                                if is_tr { "Kapat" } else { "Close" },
                                false,
                                cx.listener(|this, _, _, cx| {
                                    this.close_overlay(cx);
                                }),
                            ))
                            .child(update_modal_button(
                                "upd-err-retry",
                                if is_tr { "Tekrar Dene" } else { "Retry" },
                                true,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(rel) = retry_release.clone() {
                                        this.start_update_download(rel, cx);
                                    } else {
                                        this.start_update_check(true, cx);
                                    }
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(feature = "gui")]
fn update_modal_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let style = if primary {
        crate::components::modal::ModalButtonStyle::Primary
    } else {
        crate::components::modal::ModalButtonStyle::Secondary
    };
    crate::components::modal::modal_button(id, label, style, on_click)
        .px(px(11.0))
        .py(px(5.0))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn sample_release(ver: &str) -> AppUpdateRelease {
        AppUpdateRelease {
            version: SemVer::parse(ver).expect("semver"),
            tag_name: format!("v{ver}"),
            release_name: format!("GitRust v{ver}"),
            release_url: format!("https://github.com/TheRaven815/gitrust/releases/tag/v{ver}"),
            notes: "### Highlights\n- In-app updater".to_string(),
            published_at: Some("2026-12-10T00:00:00Z".to_string()),
            recommended_asset: Some(ReleaseAsset {
                name: format!("gitrust-{ver}-windows-x64.msi"),
                download_url: "https://example.invalid/gitrust.msi".to_string(),
                size_bytes: 12 * 1024 * 1024,
                sha256: Some("a".repeat(64)),
            }),
        }
    }

    #[test]
    fn can_auto_check_only_in_idle_uptodate_empty_and_check_error() {
        let rel = sample_release("0.2.0");
        assert!(can_auto_check_in_state(&AppUpdateState::Idle));
        assert!(can_auto_check_in_state(
            &AppUpdateState::NoPublishedReleases
        ));
        assert!(can_auto_check_in_state(&AppUpdateState::UpToDate {
            version: SemVer::parse("0.1.0").expect("v"),
        }));
        assert!(can_auto_check_in_state(&AppUpdateState::Error {
            message: "offline".to_string(),
            release: None,
        }));

        assert!(!can_auto_check_in_state(&AppUpdateState::Checking {
            manual: false,
        }));
        assert!(!can_auto_check_in_state(&AppUpdateState::Available {
            release: rel.clone(),
        }));
        assert!(!can_auto_check_in_state(&AppUpdateState::Downloading {
            release: rel.clone(),
            downloaded_bytes: 100,
            total_bytes: Some(1000),
            percent: Some(10),
            stage: UpdateDownloadStage::Downloading,
            cancel: CancellationToken::new(),
        }));
        assert!(!can_auto_check_in_state(&AppUpdateState::Installing {
            release: rel.clone(),
        }));
        assert!(!can_auto_check_in_state(&AppUpdateState::Error {
            message: "sha mismatch".to_string(),
            release: Some(rel),
        }));
    }

    #[test]
    fn update_pill_and_menu_labels_track_all_lifecycle_stages() {
        let rel = sample_release("0.2.0");
        assert!(update_pill_summary(&AppUpdateState::Idle, Locale::En).is_none());
        assert!(update_pill_summary(&AppUpdateState::NoPublishedReleases, Locale::Tr).is_none());
        assert!(
            update_pill_summary(&AppUpdateState::Checking { manual: false }, Locale::En).is_none()
        );

        let avail = update_pill_summary(
            &AppUpdateState::Available {
                release: rel.clone(),
            },
            Locale::Tr,
        )
        .expect("available pill");
        assert_eq!(avail.tone, UpdatePillTone::Available);
        assert!(avail.show_dot);
        assert_eq!(avail.label.as_deref(), Some("v0.2.0"));

        let dl = update_pill_summary(
            &AppUpdateState::Downloading {
                release: rel.clone(),
                downloaded_bytes: 5_000_000,
                total_bytes: Some(10_000_000),
                percent: Some(50),
                stage: UpdateDownloadStage::Downloading,
                cancel: CancellationToken::new(),
            },
            Locale::En,
        )
        .expect("downloading pill");
        assert_eq!(dl.tone, UpdatePillTone::Downloading);
        assert_eq!(dl.label.as_deref(), Some("50%"));
        assert!(dl.progress.is_some());

        let ready = update_pill_summary(
            &AppUpdateState::ReadyToInstall {
                release: rel.clone(),
                prepared: PreparedUpdate {
                    version: rel.version.clone(),
                    tag_name: rel.tag_name.clone(),
                    release_url: rel.release_url.clone(),
                    asset_name: "gitrust-0.2.0-windows-x64.zip".to_string(),
                    package_path: PathBuf::from("C:/cache/gitrust.zip"),
                    staged_replace_path: Some(PathBuf::from("C:/cache/extracted/gitrust.exe")),
                    install_target: Some(PathBuf::from("C:/Apps/GitRust/gitrust.exe")),
                },
            },
            Locale::Tr,
        )
        .expect("ready pill");
        assert_eq!(ready.tone, UpdatePillTone::Ready);
        assert_eq!(ready.label.as_deref(), Some("Yeniden Başlat"));

        let installing = update_pill_summary(
            &AppUpdateState::Installing {
                release: rel.clone(),
            },
            Locale::Tr,
        )
        .expect("installing pill");
        assert_eq!(installing.tone, UpdatePillTone::Downloading);
        assert_eq!(installing.label.as_deref(), Some("Yükleniyor…"));

        let menu = update_menu_label(&AppUpdateState::Available { release: rel }, Locale::Tr);
        assert!(menu.contains("0.2.0"));
    }

    #[test]
    fn download_channel_coalesces_progress_and_wakes_on_unexpected_drop() {
        use std::pin::pin;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Wake};

        struct CountingWaker(AtomicUsize);
        impl Wake for CountingWaker {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let counter = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&counter));
        let mut cx = Context::from_waker(&waker);

        let (tx, rx) = download_channel();
        {
            let mut fut = pin!(rx.recv());
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));

            tx.send_progress(UpdateDownloadProgress {
                downloaded_bytes: 100,
                total_bytes: Some(1000),
                percent: Some(10),
                stage: UpdateDownloadStage::Downloading,
            });
            tx.send_progress(UpdateDownloadProgress {
                downloaded_bytes: 500,
                total_bytes: Some(1000),
                percent: Some(50),
                stage: UpdateDownloadStage::Downloading,
            });
            assert_eq!(counter.0.load(Ordering::SeqCst), 1);

            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(DownloadChannelItem::Progress(p)) => {
                    assert_eq!(p.downloaded_bytes, 500);
                    assert_eq!(p.percent, Some(50));
                }
                other => panic!("expected coalesced progress, got {other:?}"),
            }
        }

        // Dropping sender without send_done (simulating thread panic) wakes receiver with Disconnected.
        {
            let mut fut = pin!(rx.recv());
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
            drop(tx);
            assert_eq!(counter.0.load(Ordering::SeqCst), 2);
            assert!(matches!(
                fut.as_mut().poll(&mut cx),
                Poll::Ready(DownloadChannelItem::Disconnected)
            ));
        }

        // `send_done` wakes a waiting receiver and delivers the final result payload.
        {
            let (tx2, rx2) = download_channel();
            let mut fut = pin!(rx2.recv());
            assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
            tx2.send_done(Err(gitrust_core::CoreError::invalid_input("cancelled")));
            assert_eq!(counter.0.load(Ordering::SeqCst), 3);
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(DownloadChannelItem::Done(res)) => {
                    assert!(res.is_err());
                }
                other => panic!("expected Done result, got {other:?}"),
            }
        }

        assert!(!format_download_disconnected_error(Locale::En).is_empty());
        assert!(!format_download_disconnected_error(Locale::Tr).is_empty());
        let io_err = std::io::Error::other("resource temporarily unavailable");
        assert!(format_download_spawn_error(&io_err, Locale::En).contains("resource"));
        assert!(format_download_spawn_error(&io_err, Locale::Tr).contains("resource"));
    }
}
