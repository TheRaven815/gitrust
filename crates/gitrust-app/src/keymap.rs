//! Platform-aware keyboard shortcut definitions (`secondary-*` -> `Ctrl+` on Windows/Linux,
//! `Cmd+` on macOS) and GPUI action bindings for `GitRust`.

use gitrust_core::Locale;

use crate::strings::t;

/// Human-readable metadata for a registered keyboard shortcut (used by Command Palette and
/// shortcut hints).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShortcutSpec {
    pub id: &'static str,
    pub keystroke: &'static str,
    pub label_en: &'static str,
    pub label_tr: &'static str,
    pub category_en: &'static str,
    pub category_tr: &'static str,
    pub context: Option<&'static str>,
}

impl ShortcutSpec {
    pub const fn label(self, locale: Locale) -> &'static str {
        t(locale, self.label_en, self.label_tr)
    }

    pub const fn category(self, locale: Locale) -> &'static str {
        t(locale, self.category_en, self.category_tr)
    }

    /// Formats the GPUI keystroke string (`secondary-shift-p`) into a clean platform-native
    /// display badge (`Ctrl+Shift+P` on Windows/Linux, `⌘⇧P` on macOS).
    pub fn display_badge(self) -> String {
        format_keystroke_for_platform(self.keystroke)
    }
}

/// Complete catalog of global cockpit shortcuts.
pub const COCKPIT_SHORTCUTS: &[ShortcutSpec] = &[
    ShortcutSpec {
        id: "command_palette",
        keystroke: "secondary-shift-p",
        label_en: "Open Command Palette",
        label_tr: "Komut Paletini Aç",
        category_en: "Navigation",
        category_tr: "Gezinme",
        context: None,
    },
    ShortcutSpec {
        id: "open_repo_picker",
        keystroke: "secondary-o",
        label_en: "Switch Repository",
        label_tr: "Depo Değiştir",
        category_en: "Repository",
        category_tr: "Depo",
        context: None,
    },
    ShortcutSpec {
        id: "open_branch_picker",
        keystroke: "secondary-t",
        label_en: "Switch or Filter Branch",
        label_tr: "Branch Değiştir veya Filtrele",
        category_en: "Branch",
        category_tr: "Branch",
        context: None,
    },
    ShortcutSpec {
        id: "focus_changes",
        keystroke: "secondary-k",
        label_en: "Focus Commit & Changes",
        label_tr: "Commit ve Değişikliklere Odaklan",
        category_en: "Navigation",
        category_tr: "Gezinme",
        context: None,
    },
    ShortcutSpec {
        id: "push_dialog",
        keystroke: "secondary-shift-k",
        label_en: "Push to Remote",
        label_tr: "Uzağa Push Et",
        category_en: "Sync",
        category_tr: "Senkronizasyon",
        context: None,
    },
    ShortcutSpec {
        id: "focus_log",
        keystroke: "secondary-l",
        label_en: "Focus Commit Log",
        label_tr: "Commit Geçmişine Odaklan",
        category_en: "Navigation",
        category_tr: "Gezinme",
        context: None,
    },
    ShortcutSpec {
        id: "toggle_detached_branches",
        keystroke: "secondary-b",
        label_en: "Detach / Attach Branches Column in Log",
        label_tr: "Log İçinde Branch Sütununu Ayır / Birleştir",
        category_en: "View",
        category_tr: "Görünüm",
        context: None,
    },
    ShortcutSpec {
        id: "toggle_sidebar",
        keystroke: "secondary-\\",
        label_en: "Toggle Left Sidebar",
        label_tr: "Sol Kenar Çubuğunu Aç / Kapat",
        category_en: "View",
        category_tr: "Görünüm",
        context: None,
    },
    ShortcutSpec {
        id: "sidebar_tab_1",
        keystroke: "secondary-1",
        label_en: "Show Repos Tab",
        label_tr: "Depolar Sekmesini Göster",
        category_en: "Sidebar",
        category_tr: "Kenar Çubuğu",
        context: None,
    },
    ShortcutSpec {
        id: "sidebar_tab_2",
        keystroke: "secondary-2",
        label_en: "Show Changes Tab",
        label_tr: "Değişiklikler Sekmesini Göster",
        category_en: "Sidebar",
        category_tr: "Kenar Çubuğu",
        context: None,
    },
    ShortcutSpec {
        id: "sidebar_tab_3",
        keystroke: "secondary-3",
        label_en: "Show Worktrees Tab",
        label_tr: "Worktree Sekmesini Göster",
        category_en: "Sidebar",
        category_tr: "Kenar Çubuğu",
        context: None,
    },
    ShortcutSpec {
        id: "sidebar_tab_4",
        keystroke: "secondary-4",
        label_en: "Show Stash / Shelf Tab",
        label_tr: "Stash / Raf Sekmesini Göster",
        category_en: "Sidebar",
        category_tr: "Kenar Çubuğu",
        context: None,
    },
    ShortcutSpec {
        id: "sidebar_tab_5",
        keystroke: "secondary-5",
        label_en: "Show Pull Requests Tab",
        label_tr: "Pull Request Sekmesini Göster",
        category_en: "Sidebar",
        category_tr: "Kenar Çubuğu",
        context: None,
    },
    ShortcutSpec {
        id: "commit_staged",
        keystroke: "secondary-enter",
        label_en: "Commit Staged Changes",
        label_tr: "Hazırlanan Değişiklikleri Commit Et",
        category_en: "Commit",
        category_tr: "Commit",
        context: None,
    },
    ShortcutSpec {
        id: "commit_and_push",
        keystroke: "secondary-shift-enter",
        label_en: "Commit & Push",
        label_tr: "Commit ve Push Et",
        category_en: "Commit",
        category_tr: "Commit",
        context: None,
    },
    ShortcutSpec {
        id: "rename_item",
        keystroke: "f2",
        label_en: "Rename Selected Branch or Item",
        label_tr: "Seçili Branch veya Öğeyi Yeniden Adlandır",
        category_en: "Branch",
        category_tr: "Branch",
        context: Some("CockpitWorkspace"),
    },
    ShortcutSpec {
        id: "nav_prev",
        keystroke: "left",
        label_en: "Previous File / Collapse Tree",
        label_tr: "Önceki Dosya / Ağacı Daralt",
        category_en: "Navigation",
        category_tr: "Gezinme",
        context: Some("CockpitWorkspace"),
    },
    ShortcutSpec {
        id: "nav_next",
        keystroke: "right",
        label_en: "Next File / Expand Tree",
        label_tr: "Sonraki Dosya / Ağacı Genişlet",
        category_en: "Navigation",
        category_tr: "Gezinme",
        context: Some("CockpitWorkspace"),
    },
    ShortcutSpec {
        id: "zoom_in",
        keystroke: "secondary-=",
        label_en: "Zoom In UI",
        label_tr: "Arayüzü Yakınlaştır",
        category_en: "View",
        category_tr: "Görünüm",
        context: None,
    },
    ShortcutSpec {
        id: "zoom_out",
        keystroke: "secondary--",
        label_en: "Zoom Out UI",
        label_tr: "Arayüzü Uzaklaştır",
        category_en: "View",
        category_tr: "Görünüm",
        context: None,
    },
    ShortcutSpec {
        id: "zoom_reset",
        keystroke: "secondary-0",
        label_en: "Reset UI Scale (100%)",
        label_tr: "Arayüz Ölçeğini Sıfırla (%100)",
        category_en: "View",
        category_tr: "Görünüm",
        context: None,
    },
    ShortcutSpec {
        id: "dismiss_overlay",
        keystroke: "escape",
        label_en: "Dismiss Overlay or Dialog",
        label_tr: "Açılır Pencereyi Kapat",
        category_en: "Navigation",
        category_tr: "Gezinme",
        context: None,
    },
    ShortcutSpec {
        id: "focus_next_zone",
        keystroke: "tab",
        label_en: "Focus Next Cockpit Region",
        label_tr: "Sonraki Kokpit Bölgesine Odaklan",
        category_en: "Accessibility",
        category_tr: "Erişilebilirlik",
        context: Some("CockpitWorkspace"),
    },
    ShortcutSpec {
        id: "focus_prev_zone",
        keystroke: "shift-tab",
        label_en: "Focus Previous Cockpit Region",
        label_tr: "Önceki Kokpit Bölgesine Odaklan",
        category_en: "Accessibility",
        category_tr: "Erişilebilirlik",
        context: Some("CockpitWorkspace"),
    },
    ShortcutSpec {
        id: "toggle_high_contrast",
        keystroke: "alt-shift-h",
        label_en: "Toggle High Contrast Mode",
        label_tr: "Yüksek Kontrast Modunu Aç / Kapat",
        category_en: "Accessibility",
        category_tr: "Erişilebilirlik",
        context: None,
    },
    ShortcutSpec {
        id: "open_settings",
        keystroke: "secondary-,",
        label_en: "Open Settings",
        label_tr: "Ayarları Aç",
        category_en: "Navigation",
        category_tr: "Gezinme",
        context: None,
    },
    ShortcutSpec {
        id: "open_shortcuts",
        keystroke: "secondary-/",
        label_en: "Keyboard Shortcuts Guide",
        label_tr: "Klavye Kısayolları Kılavuzu",
        category_en: "Help",
        category_tr: "Yardım",
        context: None,
    },
];

/// Formats a GPUI keystroke specification into a compact platform-appropriate shortcut label.
pub fn format_keystroke_for_platform(keystroke: &str) -> String {
    let is_macos = cfg!(target_os = "macos");
    let mut tokens: Vec<String> = Vec::new();
    let mut parts = keystroke.split('-').peekable();

    while let Some(part) = parts.next() {
        // Preserve trailing literal `-` (e.g., `secondary--` splits into `["secondary", "", ""]`).
        if part.is_empty() && parts.peek().is_some() {
            tokens.push("-".to_string());
            let _ = parts.next();
            continue;
        }
        let formatted = match part {
            "secondary" => {
                if is_macos {
                    "Cmd"
                } else {
                    "Ctrl"
                }
            }
            "ctrl" => "Ctrl",
            "shift" => "Shift",
            "alt" => {
                if is_macos {
                    "Opt"
                } else {
                    "Alt"
                }
            }
            "enter" => "Enter",
            "tab" => "Tab",
            "escape" => "Esc",
            "left" => "←",
            "right" => "→",
            "up" => "↑",
            "down" => "↓",
            "f2" => "F2",
            "\\" => "\\",
            other => {
                tokens.push(other.to_ascii_uppercase());
                continue;
            }
        };
        tokens.push(formatted.to_string());
    }

    tokens.join("+")
}

#[cfg(feature = "gui")]
pub mod gpui_actions {
    use std::rc::Rc;

    use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, actions};

    actions!(
        gitrust,
        [
            OpenCommandPalette,
            OpenRepoPicker,
            OpenBranchPicker,
            FocusChanges,
            OpenPushDialog,
            FocusLog,
            ToggleDetachedBranches,
            ToggleSidebar,
            SelectSidebarTab1,
            SelectSidebarTab2,
            SelectSidebarTab3,
            SelectSidebarTab4,
            SelectSidebarTab5,
            CommitStaged,
            CommitAndPush,
            RenameSelected,
            NavigatePrev,
            NavigateNext,
            ZoomIn,
            ZoomOut,
            ZoomReset,
            DismissOverlay,
            ToggleInspectorDock,
            CycleTheme,
            ToggleHighContrast,
            ToggleLocale,
            FocusNextZone,
            FocusPrevZone,
            ActivateFocusedZone,
            OpenAddRepo,
            OpenInitRepo,
            OpenCloneRepo,
            OpenSettings,
            FetchActive,
            PullActive,
            OpenShortcutsDialog,
            OpenAboutDialog,
            CheckForUpdates,
            Quit,
        ]
    );

    /// Loads a GPUI 0.3+ keybinding using the host OS (resolving `secondary-` to `cmd-` on macOS
    /// and `ctrl-` on Windows/Linux) and the active platform keyboard mapper.
    pub(crate) fn load_keybinding<A: Action>(
        keystrokes: &str,
        action: A,
        context: Option<&str>,
        cx: &App,
    ) -> Option<KeyBinding> {
        let context_predicate = match context {
            Some(ctx) => match KeyBindingContextPredicate::parse(ctx) {
                Ok(predicate) => Some(Rc::new(predicate)),
                Err(err) => {
                    eprintln!("[GitRust] Invalid keybinding context `{ctx}`: {err}");
                    return None;
                }
            },
            None => None,
        };
        match KeyBinding::load(
            keystrokes,
            Box::new(action),
            context_predicate,
            false,
            None,
            cx,
        ) {
            Ok(binding) => Some(binding),
            Err(err) => {
                eprintln!("[GitRust] Invalid keybinding `{keystrokes}`: {err}");
                None
            }
        }
    }

    /// Keybinding context restricting workspace navigation/rename shortcuts so they never fire
    /// inside text inputs or while a modal overlay owns focus.
    const WORKSPACE_ONLY_CTX: Option<&str> =
        Some("CockpitWorkspace && !TextField && !MultilineTextField && !ModalOverlay");

    /// Keystroke and context pairs registered by [`register_keybindings`].
    #[cfg(test)]
    pub(crate) const REGISTERED_GLOBAL_KEYSTROKES: &[(&str, Option<&str>)] = &[
        ("secondary-shift-p", None),
        ("secondary-o", None),
        ("secondary-t", None),
        ("secondary-k", None),
        ("secondary-shift-k", None),
        ("secondary-l", None),
        ("secondary-b", None),
        ("secondary-\\", None),
        ("secondary-1", None),
        ("secondary-2", None),
        ("secondary-3", None),
        ("secondary-4", None),
        ("secondary-5", None),
        ("secondary-enter", None),
        ("secondary-shift-enter", None),
        ("f2", WORKSPACE_ONLY_CTX),
        ("left", WORKSPACE_ONLY_CTX),
        ("right", WORKSPACE_ONLY_CTX),
        ("secondary-=", None),
        ("secondary-+", None),
        ("secondary--", None),
        ("secondary-0", None),
        ("escape", None),
        ("tab", WORKSPACE_ONLY_CTX),
        ("shift-tab", WORKSPACE_ONLY_CTX),
        ("enter", WORKSPACE_ONLY_CTX),
        ("alt-shift-h", None),
        ("secondary-,", None),
        ("secondary-/", None),
        ("secondary-q", None),
    ];

    /// Registers all `GitRust` keyboard shortcuts into the GPUI application keymap.
    pub fn register_keybindings(cx: &mut App) {
        let bindings: Vec<KeyBinding> = [
            load_keybinding("secondary-shift-p", OpenCommandPalette, None, cx),
            load_keybinding("secondary-o", OpenRepoPicker, None, cx),
            load_keybinding("secondary-t", OpenBranchPicker, None, cx),
            load_keybinding("secondary-k", FocusChanges, None, cx),
            load_keybinding("secondary-shift-k", OpenPushDialog, None, cx),
            load_keybinding("secondary-l", FocusLog, None, cx),
            load_keybinding("secondary-b", ToggleDetachedBranches, None, cx),
            load_keybinding("secondary-\\", ToggleSidebar, None, cx),
            load_keybinding("secondary-1", SelectSidebarTab1, None, cx),
            load_keybinding("secondary-2", SelectSidebarTab2, None, cx),
            load_keybinding("secondary-3", SelectSidebarTab3, None, cx),
            load_keybinding("secondary-4", SelectSidebarTab4, None, cx),
            load_keybinding("secondary-5", SelectSidebarTab5, None, cx),
            load_keybinding("secondary-enter", CommitStaged, None, cx),
            load_keybinding("secondary-shift-enter", CommitAndPush, None, cx),
            load_keybinding("f2", RenameSelected, WORKSPACE_ONLY_CTX, cx),
            load_keybinding("left", NavigatePrev, WORKSPACE_ONLY_CTX, cx),
            load_keybinding("right", NavigateNext, WORKSPACE_ONLY_CTX, cx),
            load_keybinding("secondary-=", ZoomIn, None, cx),
            load_keybinding("secondary-+", ZoomIn, None, cx),
            load_keybinding("secondary--", ZoomOut, None, cx),
            load_keybinding("secondary-0", ZoomReset, None, cx),
            load_keybinding("escape", DismissOverlay, None, cx),
            load_keybinding("tab", FocusNextZone, WORKSPACE_ONLY_CTX, cx),
            load_keybinding("shift-tab", FocusPrevZone, WORKSPACE_ONLY_CTX, cx),
            load_keybinding("enter", ActivateFocusedZone, WORKSPACE_ONLY_CTX, cx),
            load_keybinding("alt-shift-h", ToggleHighContrast, None, cx),
            load_keybinding("secondary-,", OpenSettings, None, cx),
            load_keybinding("secondary-/", OpenShortcutsDialog, None, cx),
            load_keybinding("secondary-q", Quit, None, cx),
        ]
        .into_iter()
        .flatten()
        .collect();
        cx.bind_keys(bindings);
        crate::text_field::register_text_field_keybindings(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_keystrokes_cleanly() {
        let palette = format_keystroke_for_platform("secondary-shift-p");
        let zoom_out = format_keystroke_for_platform("secondary--");
        let sidebar = format_keystroke_for_platform("secondary-\\");
        assert!(palette.ends_with("+Shift+P"));
        assert!(zoom_out.ends_with("+-"));
        assert!(sidebar.ends_with("+\\"));
        assert_eq!(format_keystroke_for_platform("f2"), "F2");
        assert_eq!(format_keystroke_for_platform("left"), "←");
    }

    #[test]
    fn shortcut_catalog_contains_all_required_bindings() {
        let required = [
            "secondary-o",
            "secondary-k",
            "secondary-shift-k",
            "secondary-t",
            "secondary-l",
            "secondary-b",
            "secondary-\\",
            "secondary-1",
            "secondary-2",
            "secondary-3",
            "secondary-4",
            "secondary-5",
            "secondary-enter",
            "secondary-shift-p",
            "secondary-=",
            "secondary--",
            "secondary-0",
            "f2",
            "left",
            "right",
            "secondary-,",
            "secondary-/",
        ];
        for key in required {
            assert!(
                COCKPIT_SHORTCUTS.iter().any(|s| s.keystroke == key),
                "missing required shortcut {key}"
            );
        }
    }

    #[test]
    fn all_shortcut_specs_have_non_empty_bilingual_labels_and_categories() {
        for spec in COCKPIT_SHORTCUTS {
            assert!(!spec.id.is_empty());
            assert!(!spec.label(Locale::En).is_empty());
            assert!(!spec.label(Locale::Tr).is_empty());
            assert!(!spec.category(Locale::En).is_empty());
            assert!(!spec.category(Locale::Tr).is_empty());
            assert!(!spec.display_badge().is_empty());
        }
    }

    #[cfg(feature = "gui")]
    #[test]
    fn all_registered_and_catalog_keystrokes_parse_on_every_os() {
        use gpui::{KeyBindingContextPredicate, Keystroke, OperatingSystem};

        let all_oses = [
            OperatingSystem::Windows,
            OperatingSystem::Mac,
            OperatingSystem::Linux,
        ];

        for (keystroke, context) in gpui_actions::REGISTERED_GLOBAL_KEYSTROKES {
            if let Some(ctx) = context {
                KeyBindingContextPredicate::parse(ctx)
                    .unwrap_or_else(|e| panic!("invalid keybinding context `{ctx}`: {e}"));
            }
            for os in all_oses {
                let parsed = Keystroke::parse_with_os(keystroke, os).unwrap_or_else(|e| {
                    panic!("invalid registered keystroke `{keystroke}` on {os:?}: {e}")
                });
                if keystroke.starts_with("secondary-") {
                    if os == OperatingSystem::Mac {
                        assert!(
                            parsed.modifiers.platform && !parsed.modifiers.control,
                            "expected `secondary-` to map to platform on macOS for `{keystroke}`"
                        );
                    } else {
                        assert!(
                            parsed.modifiers.control && !parsed.modifiers.platform,
                            "expected `secondary-` to map to control on {os:?} for `{keystroke}`"
                        );
                    }
                }
            }
        }

        for spec in COCKPIT_SHORTCUTS {
            if let Some(ctx) = spec.context {
                KeyBindingContextPredicate::parse(ctx)
                    .unwrap_or_else(|e| panic!("invalid catalog context `{ctx}`: {e}"));
            }
            for os in all_oses {
                Keystroke::parse_with_os(spec.keystroke, os).unwrap_or_else(|e| {
                    panic!(
                        "invalid catalog keystroke `{}` ({}) on {os:?}: {e}",
                        spec.keystroke, spec.id
                    )
                });
            }
        }
    }
}
