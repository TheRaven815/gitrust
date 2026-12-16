//! Accessibility metadata, semantic ARIA-style roles, and deterministic `Tab` / `Shift+Tab`
//! keyboard focus-ring navigation across the `GitRust` desktop cockpit.

use gitrust_core::Locale;

use crate::strings::t;

/// Semantic accessibility role assigned to interactive landmarks and controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum A11yRole {
    Banner,
    Toolbar,
    Navigation,
    Region,
    TabList,
    Tab,
    List,
    ListItem,
    Tree,
    TreeItem,
    Button,
    Textbox,
    Dialog,
    Menu,
    MenuItem,
    Checkbox,
    Status,
}

impl A11yRole {
    /// Localized screen-reader / status-bar role badge.
    pub const fn localized_name(self, locale: Locale) -> &'static str {
        match self {
            Self::Banner => t(locale, "Banner", "Başlık Çubuğu"),
            Self::Toolbar => t(locale, "Toolbar", "Araç Çubuğu"),
            Self::Navigation => t(locale, "Navigation", "Gezinme"),
            Self::Region => t(locale, "Region", "Bölge"),
            Self::TabList => t(locale, "Tab List", "Sekme Listesi"),
            Self::Tab => t(locale, "Tab", "Sekme"),
            Self::List => t(locale, "List", "Liste"),
            Self::ListItem => t(locale, "List Item", "Liste Öğesi"),
            Self::Tree => t(locale, "Tree", "Ağaç"),
            Self::TreeItem => t(locale, "Tree Item", "Ağaç Öğesi"),
            Self::Button => t(locale, "Button", "Düğme"),
            Self::Textbox => t(locale, "Text Input", "Metin Alanı"),
            Self::Dialog => t(locale, "Dialog", "İletişim Kutusu"),
            Self::Menu => t(locale, "Menu", "Menü"),
            Self::MenuItem => t(locale, "Menu Item", "Menü Öğesi"),
            Self::Checkbox => t(locale, "Checkbox", "Onay Kutusu"),
            Self::Status => t(locale, "Status", "Durum"),
        }
    }
}

/// Structured accessibility descriptor attached to cockpit landmarks and interactive controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct A11yMeta {
    pub role: A11yRole,
    pub label_en: &'static str,
    pub label_tr: &'static str,
    pub hint_en: &'static str,
    pub hint_tr: &'static str,
    pub shortcut: Option<&'static str>,
}

impl A11yMeta {
    pub const fn label(self, locale: Locale) -> &'static str {
        t(locale, self.label_en, self.label_tr)
    }

    pub const fn hint(self, locale: Locale) -> &'static str {
        t(locale, self.hint_en, self.hint_tr)
    }

    /// Formats a clear keyboard-focus announcement for the live status bar.
    pub fn announcement(self, locale: Locale) -> String {
        let role = self.role.localized_name(locale);
        let label = self.label(locale);
        let hint = self.hint(locale);
        match self.shortcut {
            Some(sc) => {
                let formatted = format_a11y_shortcut(sc);
                format!("[{role}] {label} — {hint} ({formatted})")
            }
            None => format!("[{role}] {label} — {hint}"),
        }
    }
}

fn format_a11y_shortcut(spec: &str) -> String {
    if let Some((start, end)) = spec.split_once("..") {
        let formatted_start = crate::keymap::format_keystroke_for_platform(start);
        return format!("{formatted_start}..{end}");
    }
    crate::keymap::format_keystroke_for_platform(spec)
}

/// Ordered keyboard focus landmarks traversed by `Tab` / `Shift+Tab`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusZone {
    TopBarRepoPicker,
    TopBarBranchPicker,
    TopBarSyncControls,
    ActivityRail,
    SidebarTabs,
    SidebarList,
    CenterTabStrip,
    CenterMainPane,
    InspectorPanel,
}

impl FocusZone {
    /// Complete canonical reading/focus order (top-to-bottom, left-to-right).
    pub const ALL: &'static [Self] = &[
        Self::TopBarRepoPicker,
        Self::TopBarBranchPicker,
        Self::TopBarSyncControls,
        Self::ActivityRail,
        Self::SidebarTabs,
        Self::SidebarList,
        Self::CenterTabStrip,
        Self::CenterMainPane,
        Self::InspectorPanel,
    ];

    /// Semantic accessibility metadata for this focus landmark.
    pub const fn a11y(self) -> A11yMeta {
        match self {
            Self::TopBarRepoPicker => A11yMeta {
                role: A11yRole::Button,
                label_en: "Repository Switcher",
                label_tr: "Depo Değiştirici",
                hint_en: "Press Enter to open repository picker",
                hint_tr: "Depo seçiciyi açmak için Enter'a basın",
                shortcut: Some("secondary-o"),
            },
            Self::TopBarBranchPicker => A11yMeta {
                role: A11yRole::Button,
                label_en: "Branch Switcher",
                label_tr: "Branch Değiştirici",
                hint_en: "Press Enter to switch or filter branches",
                hint_tr: "Branch değiştirmek veya filtrelemek için Enter'a basın",
                shortcut: Some("secondary-t"),
            },
            Self::TopBarSyncControls => A11yMeta {
                role: A11yRole::Toolbar,
                label_en: "Remote Sync Controls",
                label_tr: "Uzak Senkronizasyon Araç Çubuğu",
                hint_en: "Press Enter to fetch active repository",
                hint_tr: "Aktif depoyu fetch etmek için Enter'a basın",
                shortcut: None,
            },
            Self::ActivityRail => A11yMeta {
                role: A11yRole::Navigation,
                label_en: "Activity Rail",
                label_tr: "Aktivite Şeridi",
                hint_en: "Press Enter to cycle Git, Files, GitHub, and Settings",
                hint_tr: "Git, Dosyalar, GitHub ve Ayarlar arasında geçmek için Enter'a basın",
                shortcut: None,
            },
            Self::SidebarTabs => A11yMeta {
                role: A11yRole::TabList,
                label_en: "Sidebar Tabs",
                label_tr: "Kenar Çubuğu Sekmeleri",
                hint_en: "Press Enter to cycle Repos, Changes, Worktrees, Stash, PRs",
                hint_tr: "Depolar, Değişiklik, Worktree, Stash, PR sekmeleri için Enter'a basın",
                shortcut: Some("secondary-1..5"),
            },
            Self::SidebarList => A11yMeta {
                role: A11yRole::Tree,
                label_en: "Sidebar Explorer",
                label_tr: "Kenar Çubuğu Gezgini",
                hint_en: "Use arrow keys to navigate items, Enter to open",
                hint_tr: "Öğeler arasında gezinmek için ok tuşlarını, açmak için Enter'ı kullanın",
                shortcut: Some("secondary-\\"),
            },
            Self::CenterTabStrip => A11yMeta {
                role: A11yRole::TabList,
                label_en: "Workspace Tabs",
                label_tr: "Çalışma Alanı Sekmeleri",
                hint_en: "Press Enter to cycle Log, Changes, Diff, Files, Conflicts, Compare",
                hint_tr: "Geçmiş, Değişiklik, Diff, Dosyalar, Çakışma ve Karşılaştır için Enter",
                shortcut: Some("secondary-l"),
            },
            Self::CenterMainPane => A11yMeta {
                role: A11yRole::Region,
                label_en: "Primary Workspace Pane",
                label_tr: "Ana Çalışma Alanı Paneli",
                hint_en: "Commit history, diff viewer, conflict resolver, and editor",
                hint_tr: "Commit geçmişi, diff görüntüleyici, çakışma çözücü ve editör",
                shortcut: Some("secondary-k"),
            },
            Self::InspectorPanel => A11yMeta {
                role: A11yRole::Region,
                label_en: "Commit & File Inspector",
                label_tr: "Commit ve Dosya Müfettişi",
                hint_en: "Press Enter to copy selected commit SHA",
                hint_tr: "Seçili commit SHA'sını kopyalamak için Enter'a basın",
                shortcut: None,
            },
        }
    }
}

/// Effective visibility of optional cockpit panels for focus-ring traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusPanelVisibility {
    pub sidebar_visible: bool,
    pub center_tabs_visible: bool,
    pub inspector_visible: bool,
}

/// Tracks active keyboard focus landmark and visible focus-ring state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FocusOrderState {
    pub active_zone: Option<FocusZone>,
    pub ring_visible: bool,
}

impl FocusOrderState {
    /// Returns `true` when `zone` should display a high-visibility keyboard focus ring.
    pub fn is_ring_active(&self, zone: FocusZone) -> bool {
        self.ring_visible && self.active_zone == Some(zone)
    }

    /// Clears the keyboard focus ring (e.g., after mouse click or Escape).
    pub fn clear_ring(&mut self) {
        self.ring_visible = false;
        self.active_zone = None;
    }

    /// Advances focus to the next visible landmark (`Tab`).
    pub fn step_next(&mut self, sidebar_visible: bool, inspector_visible: bool) -> FocusZone {
        self.step_next_for(FocusPanelVisibility {
            sidebar_visible,
            center_tabs_visible: true,
            inspector_visible,
        })
    }

    /// Advances focus to the next visible landmark (`Tab`) using full panel visibility flags.
    pub fn step_next_for(&mut self, visibility: FocusPanelVisibility) -> FocusZone {
        let zones = visible_zones_for(visibility);
        let next = match self
            .active_zone
            .and_then(|z| zones.iter().position(|&c| c == z))
        {
            Some(idx) => zones[(idx + 1) % zones.len()],
            None => zones[0],
        };
        self.active_zone = Some(next);
        self.ring_visible = true;
        next
    }

    /// Moves focus to the previous visible landmark (`Shift+Tab`).
    pub fn step_prev(&mut self, sidebar_visible: bool, inspector_visible: bool) -> FocusZone {
        self.step_prev_for(FocusPanelVisibility {
            sidebar_visible,
            center_tabs_visible: true,
            inspector_visible,
        })
    }

    /// Moves focus to the previous visible landmark (`Shift+Tab`) using full panel visibility flags.
    pub fn step_prev_for(&mut self, visibility: FocusPanelVisibility) -> FocusZone {
        let zones = visible_zones_for(visibility);
        let prev = match self
            .active_zone
            .and_then(|z| zones.iter().position(|&c| c == z))
        {
            Some(idx) => zones[(idx + zones.len() - 1) % zones.len()],
            None => zones[zones.len() - 1],
        };
        self.active_zone = Some(prev);
        self.ring_visible = true;
        prev
    }
}

fn visible_zones_for(visibility: FocusPanelVisibility) -> Vec<FocusZone> {
    FocusZone::ALL
        .iter()
        .copied()
        .filter(|zone| match zone {
            FocusZone::SidebarTabs | FocusZone::SidebarList => visibility.sidebar_visible,
            FocusZone::CenterTabStrip => visibility.center_tabs_visible,
            FocusZone::InspectorPanel => visibility.inspector_visible,
            _ => true,
        })
        .collect()
}

#[cfg(test)]
fn visible_zones(sidebar_visible: bool, inspector_visible: bool) -> Vec<FocusZone> {
    visible_zones_for(FocusPanelVisibility {
        sidebar_visible,
        center_tabs_visible: true,
        inspector_visible,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_and_shift_tab_cycle_all_visible_zones_and_skip_hidden_panels() {
        let mut state = FocusOrderState::default();
        assert!(!state.is_ring_active(FocusZone::TopBarRepoPicker));

        // Full layout (9 zones)
        let first = state.step_next(true, true);
        assert_eq!(first, FocusZone::TopBarRepoPicker);
        assert!(state.is_ring_active(FocusZone::TopBarRepoPicker));

        // Reverse wraps to InspectorPanel
        let wrapped_back = state.step_prev(true, true);
        assert_eq!(wrapped_back, FocusZone::InspectorPanel);

        // Hidden sidebar + hidden inspector skips SidebarTabs, SidebarList, InspectorPanel
        state.clear_ring();
        let mut visited = Vec::new();
        for _ in 0..6 {
            visited.push(state.step_next(false, false));
        }
        assert!(!visited.contains(&FocusZone::SidebarTabs));
        assert!(!visited.contains(&FocusZone::SidebarList));
        assert!(!visited.contains(&FocusZone::InspectorPanel));
        assert_eq!(visited.len(), 6);
        // Next step wraps cleanly back to TopBarRepoPicker
        assert_eq!(state.step_next(false, false), FocusZone::TopBarRepoPicker);
    }

    #[test]
    fn every_focus_zone_has_bilingual_accessibility_metadata() {
        for &zone in FocusZone::ALL {
            let meta = zone.a11y();
            let en = meta.announcement(Locale::En);
            let tr = meta.announcement(Locale::Tr);
            assert!(!en.is_empty());
            assert!(!tr.is_empty());
            assert!(en.starts_with('['));
            assert!(tr.starts_with('['));
            assert_ne!(en, tr);
        }
    }

    #[test]
    fn every_a11y_role_has_non_empty_bilingual_name() {
        let roles = [
            A11yRole::Banner,
            A11yRole::Toolbar,
            A11yRole::Navigation,
            A11yRole::Region,
            A11yRole::TabList,
            A11yRole::Tab,
            A11yRole::List,
            A11yRole::ListItem,
            A11yRole::Tree,
            A11yRole::TreeItem,
            A11yRole::Button,
            A11yRole::Textbox,
            A11yRole::Dialog,
            A11yRole::Menu,
            A11yRole::MenuItem,
            A11yRole::Checkbox,
            A11yRole::Status,
        ];
        for role in roles {
            assert!(!role.localized_name(Locale::En).is_empty());
            assert!(!role.localized_name(Locale::Tr).is_empty());
        }
    }

    #[test]
    fn visible_focus_zones_tracks_sidebar_and_inspector_combinations() {
        assert_eq!(visible_zones(true, true).len(), 9);
        assert_eq!(visible_zones(true, false).len(), 8);
        assert_eq!(visible_zones(false, true).len(), 7);
        assert_eq!(visible_zones(false, false).len(), 6);

        let settings_vis = FocusPanelVisibility {
            sidebar_visible: false,
            center_tabs_visible: false,
            inspector_visible: false,
        };
        let mut state = FocusOrderState::default();
        let mut visited = Vec::new();
        for _ in 0..5 {
            visited.push(state.step_next_for(settings_vis));
        }
        assert_eq!(visited.len(), 5);
        assert!(!visited.contains(&FocusZone::SidebarTabs));
        assert!(!visited.contains(&FocusZone::SidebarList));
        assert!(!visited.contains(&FocusZone::CenterTabStrip));
        assert!(!visited.contains(&FocusZone::InspectorPanel));
        assert_eq!(
            state.step_next_for(settings_vis),
            FocusZone::TopBarRepoPicker
        );
    }

    #[test]
    fn sync_controls_a11y_does_not_misreport_push_shortcut_and_formats_platform_keys() {
        let sync = FocusZone::TopBarSyncControls.a11y();
        assert_eq!(sync.shortcut, None);
        assert!(!sync.announcement(Locale::En).contains("Shift+K"));

        let repo_ann = FocusZone::TopBarRepoPicker.a11y().announcement(Locale::En);
        let expected_key = crate::keymap::format_keystroke_for_platform("secondary-o");
        assert!(repo_ann.contains(&expected_key), "got: {repo_ann}");

        let tabs_ann = FocusZone::SidebarTabs.a11y().announcement(Locale::Tr);
        let expected_tab_start = crate::keymap::format_keystroke_for_platform("secondary-1");
        assert!(
            tabs_ann.contains(&format!("{expected_tab_start}..5")),
            "got: {tabs_ann}"
        );
    }
}
