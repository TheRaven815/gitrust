//! Native OS application menu bar (`cx.set_menus`) for `GitRust` with 7 localized groups:
//! `GitRust`, `File`, `Edit` (with native `OsAction` hooks), `View`, `Git`, `Window`, and `Help`.

use gitrust_core::Locale;

use crate::strings::t;

/// Canonical 7-group native menu bar titles localized for EN / TR.
pub fn native_menu_group_names(locale: Locale) -> [&'static str; 7] {
    [
        "GitRust",
        t(locale, "File", "Dosya"),
        t(locale, "Edit", "Düzen"),
        t(locale, "View", "Görünüm"),
        "Git",
        t(locale, "Window", "Pencere"),
        t(locale, "Help", "Yardım"),
    ]
}

/// Builds the full 7-group native GPUI menu bar for `locale`.
#[cfg(feature = "gui")]
#[allow(clippy::too_many_lines)]
pub fn build_app_menus(locale: Locale) -> Vec<gpui::Menu> {
    use gpui::{Menu, MenuItem, OsAction};

    use crate::keymap::gpui_actions::{
        CheckForUpdates, CommitAndPush, CommitStaged, CycleTheme, FetchActive, FocusChanges,
        FocusLog, OpenAboutDialog, OpenAddRepo, OpenBranchPicker, OpenCloneRepo,
        OpenCommandPalette, OpenInitRepo, OpenPushDialog, OpenRepoPicker, OpenSettings,
        OpenShortcutsDialog, PullActive, Quit, SelectSidebarTab1, SelectSidebarTab2,
        SelectSidebarTab3, SelectSidebarTab4, SelectSidebarTab5, ToggleDetachedBranches,
        ToggleHighContrast, ToggleInspectorDock, ToggleLocale, ToggleSidebar, ZoomIn, ZoomOut,
        ZoomReset,
    };
    use crate::text_field::{TfCopy, TfCut, TfPaste, TfRedo, TfSelectAll, TfUndo};

    let names = native_menu_group_names(locale);

    vec![
        // 1. Application Menu (`GitRust`)
        Menu {
            name: names[0].into(),
            items: vec![
                MenuItem::action(
                    t(locale, "About GitRust", "GitRust Hakkında"),
                    OpenAboutDialog,
                ),
                MenuItem::action(
                    t(locale, "Check for Updates…", "Güncellemeleri Denetle…"),
                    CheckForUpdates,
                ),
                MenuItem::separator(),
                MenuItem::action(t(locale, "Settings…", "Ayarlar…"), OpenSettings),
                MenuItem::separator(),
                MenuItem::action(t(locale, "Quit GitRust", "GitRust'tan Çık"), Quit),
            ],
            disabled: false,
        },
        // 2. File Menu
        Menu {
            name: names[1].into(),
            items: vec![
                MenuItem::action(
                    t(locale, "Add Local Repository…", "Yerel Depo Ekle…"),
                    OpenAddRepo,
                ),
                MenuItem::action(
                    t(locale, "Clone Repository…", "Depo Klonla…"),
                    OpenCloneRepo,
                ),
                MenuItem::action(
                    t(locale, "Initialize New Repository…", "Yeni Depo Başlat…"),
                    OpenInitRepo,
                ),
                MenuItem::separator(),
                MenuItem::action(
                    t(locale, "Switch Repository…", "Depo Değiştir…"),
                    OpenRepoPicker,
                ),
                MenuItem::action(
                    t(locale, "Command Palette…", "Komut Paleti…"),
                    OpenCommandPalette,
                ),
                MenuItem::separator(),
                MenuItem::action(t(locale, "Settings…", "Ayarlar…"), OpenSettings),
            ],
            disabled: false,
        },
        // 3. Edit Menu (with OS-native OsAction hooks)
        Menu {
            name: names[2].into(),
            items: vec![
                MenuItem::os_action(t(locale, "Undo", "Geri Al"), TfUndo, OsAction::Undo),
                MenuItem::os_action(t(locale, "Redo", "Yinele"), TfRedo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action(t(locale, "Cut", "Kes"), TfCut, OsAction::Cut),
                MenuItem::os_action(t(locale, "Copy", "Kopyala"), TfCopy, OsAction::Copy),
                MenuItem::os_action(t(locale, "Paste", "Yapıştır"), TfPaste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::os_action(
                    t(locale, "Select All", "Tümünü Seç"),
                    TfSelectAll,
                    OsAction::SelectAll,
                ),
            ],
            disabled: false,
        },
        // 4. View Menu
        Menu {
            name: names[3].into(),
            items: vec![
                MenuItem::action(
                    t(locale, "Toggle Sidebar", "Kenar Çubuğunu Aç / Kapat"),
                    ToggleSidebar,
                ),
                MenuItem::action(
                    t(
                        locale,
                        "Detach / Attach Branches Column",
                        "Branch Sütununu Ayır / Birleştir",
                    ),
                    ToggleDetachedBranches,
                ),
                MenuItem::action(
                    t(
                        locale,
                        "Cycle Inspector Dock",
                        "İnceleyici Konumunu Değiştir",
                    ),
                    ToggleInspectorDock,
                ),
                MenuItem::separator(),
                MenuItem::action(t(locale, "Cycle Theme", "Tema Değiştir"), CycleTheme),
                MenuItem::action(
                    t(
                        locale,
                        "Toggle High Contrast",
                        "Yüksek Kontrastı Aç / Kapat",
                    ),
                    ToggleHighContrast,
                ),
                MenuItem::action(
                    t(
                        locale,
                        "Switch Language (EN / TR)",
                        "Dil Değiştir (EN / TR)",
                    ),
                    ToggleLocale,
                ),
                MenuItem::separator(),
                MenuItem::action(t(locale, "Zoom In", "Yakınlaştır"), ZoomIn),
                MenuItem::action(t(locale, "Zoom Out", "Uzaklaştır"), ZoomOut),
                MenuItem::action(
                    t(locale, "Reset Zoom (100%)", "Ölçeği Sıfırla (%100)"),
                    ZoomReset,
                ),
            ],
            disabled: false,
        },
        // 5. Git Menu
        Menu {
            name: names[4].into(),
            items: vec![
                MenuItem::action(
                    t(locale, "Fetch Active Repository", "Aktif Depoyu Fetch Et"),
                    FetchActive,
                ),
                MenuItem::action(t(locale, "Pull…", "Pull…"), PullActive),
                MenuItem::action(t(locale, "Push…", "Push…"), OpenPushDialog),
                MenuItem::separator(),
                MenuItem::action(
                    t(locale, "Commit Staged", "Hazırlananları Commit Et"),
                    CommitStaged,
                ),
                MenuItem::action(
                    t(locale, "Commit & Push", "Commit ve Push Et"),
                    CommitAndPush,
                ),
                MenuItem::separator(),
                MenuItem::action(
                    t(locale, "Switch Branch…", "Branch Değiştir…"),
                    OpenBranchPicker,
                ),
                MenuItem::action(
                    t(locale, "Focus Changes", "Değişikliklere Odaklan"),
                    FocusChanges,
                ),
                MenuItem::action(
                    t(locale, "Focus Commit Log", "Commit Geçmişine Odaklan"),
                    FocusLog,
                ),
            ],
            disabled: false,
        },
        // 6. Window Menu
        Menu {
            name: names[5].into(),
            items: vec![
                MenuItem::action(t(locale, "Repos Tab", "Depolar Sekmesi"), SelectSidebarTab1),
                MenuItem::action(
                    t(locale, "Changes Tab", "Değişiklikler Sekmesi"),
                    SelectSidebarTab2,
                ),
                MenuItem::action(
                    t(locale, "Worktrees Tab", "Worktree Sekmesi"),
                    SelectSidebarTab3,
                ),
                MenuItem::action(
                    t(locale, "Stashes & Shelf Tab", "Stash ve Raf Sekmesi"),
                    SelectSidebarTab4,
                ),
                MenuItem::action(
                    t(locale, "Pull Requests Tab", "Pull Request Sekmesi"),
                    SelectSidebarTab5,
                ),
            ],
            disabled: false,
        },
        // 7. Help Menu
        Menu {
            name: names[6].into(),
            items: vec![
                MenuItem::action(
                    t(locale, "Keyboard Shortcuts", "Klavye Kısayolları"),
                    OpenShortcutsDialog,
                ),
                MenuItem::action(
                    t(locale, "Check for Updates…", "Güncellemeleri Denetle…"),
                    CheckForUpdates,
                ),
                MenuItem::separator(),
                MenuItem::action(
                    t(locale, "About GitRust", "GitRust Hakkında"),
                    OpenAboutDialog,
                ),
            ],
            disabled: false,
        },
    ]
}

/// Registers the localized 7-group native OS menu bar on the GPUI `App`.
#[cfg(feature = "gui")]
pub fn install_app_menus(cx: &mut gpui::App, locale: Locale) {
    cx.set_menus(build_app_menus(locale));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_seven_localized_menu_groups() {
        let en = native_menu_group_names(Locale::En);
        assert_eq!(
            en,
            ["GitRust", "File", "Edit", "View", "Git", "Window", "Help"]
        );

        let tr = native_menu_group_names(Locale::Tr);
        assert_eq!(
            tr,
            [
                "GitRust",
                "Dosya",
                "Düzen",
                "Görünüm",
                "Git",
                "Pencere",
                "Yardım"
            ]
        );
    }

    #[cfg(feature = "gui")]
    #[test]
    fn builds_seven_gpui_menus_with_os_edit_actions() {
        let menus = build_app_menus(Locale::En);
        assert_eq!(menus.len(), 7);
        let edit_menu = &menus[2];
        assert_eq!(edit_menu.name.as_ref(), "Edit");
        let os_action_count = edit_menu
            .items
            .iter()
            .filter(|item| {
                matches!(
                    item,
                    gpui::MenuItem::Action {
                        os_action: Some(_),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(os_action_count, 6);
    }
}
