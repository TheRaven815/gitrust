//! Bilingual (`tr` + `en`) UI string catalog for `GitRust`.
//!
//! Every user-visible label, tooltip hint, command palette item, and dialog message reads through
//! [`UiStrings::for_locale`] so switching language in Settings updates the entire interface live
//! without restarting.

use gitrust_core::Locale;

/// Shorthand helper to pick an English or Turkish static string for the given locale.
pub const fn t(locale: Locale, en: &'static str, tr: &'static str) -> &'static str {
    match locale {
        Locale::En => en,
        Locale::Tr => tr,
    }
}

/// Structured UI string catalog for the cockpit shell.
#[derive(Debug, Clone, Copy)]
pub struct UiStrings {
    pub app_title: &'static str,
    // Activity rail
    pub rail_git: &'static str,
    pub rail_files: &'static str,
    pub rail_github: &'static str,
    pub rail_settings: &'static str,
    // Top chrome bar
    pub repo_picker_hint: &'static str,
    pub branch_picker_hint: &'static str,
    pub worktree_exit_hint: &'static str,
    pub fetch_label: &'static str,
    pub pull_label: &'static str,
    pub push_label: &'static str,
    pub more_actions_hint: &'static str,
    // Sidebar tabs
    pub tab_repos: &'static str,
    pub tab_changes: &'static str,
    pub tab_worktrees: &'static str,
    pub tab_stashes: &'static str,
    pub tab_prs: &'static str,
    // Branches drawer
    pub branches_drawer_title: &'static str,
    pub branch_filter_placeholder: &'static str,
    pub section_head: &'static str,
    pub section_local: &'static str,
    pub section_remote: &'static str,
    pub section_tags: &'static str,
    pub section_favorites: &'static str,
    pub upstream_label: &'static str,
    pub upstream_none: &'static str,
    pub upstream_bind_cta: &'static str,
    pub fetched_label: &'static str,
    pub fetched_never: &'static str,
    // Center workspace tabs
    pub center_tab_log: &'static str,
    pub center_tab_changes: &'static str,
    pub center_tab_commit_diff: &'static str,
    pub center_tab_file_viewer: &'static str,
    pub center_tab_stash_diff: &'static str,
    pub center_tab_pr_diff: &'static str,
    pub detach_branches_hint: &'static str,
    pub toggle_sidebar_hint: &'static str,
    // Inspector
    pub inspector_title: &'static str,
    pub inspector_copy_sha: &'static str,
    pub inspector_parents: &'static str,
    pub inspector_refs: &'static str,
    pub inspector_changed_files: &'static str,
    pub inspector_dock_bottom: &'static str,
    pub inspector_dock_right: &'static str,
    pub action_cherry_pick: &'static str,
    pub action_revert: &'static str,
    pub action_checkout: &'static str,
    pub action_open_diff: &'static str,
    // Overlays & dialogs
    pub command_palette_title: &'static str,
    pub command_palette_placeholder: &'static str,
    pub repo_picker_placeholder: &'static str,
    pub branch_picker_placeholder: &'static str,
    pub no_matches: &'static str,
    pub confirm_cancel: &'static str,
    pub confirm_proceed: &'static str,
    // Status bar
    pub status_ready: &'static str,
    pub status_idle: &'static str,
    pub status_bg_tasks: &'static str,
    // Commit composer / settings
    pub commit_summary_placeholder: &'static str,
    pub commit_body_placeholder: &'static str,
    pub commit_button: &'static str,
    pub settings_title: &'static str,
    pub settings_theme: &'static str,
    pub settings_language: &'static str,
    pub settings_ui_scale: &'static str,
    pub settings_typography: &'static str,
}

impl UiStrings {
    #[allow(clippy::too_many_lines)]
    pub const fn for_locale(locale: Locale) -> Self {
        match locale {
            Locale::En => Self {
                app_title: "GitRust",
                rail_git: "Git Workspace",
                rail_files: "Project Files",
                rail_github: "GitHub & PRs",
                rail_settings: "Settings",
                repo_picker_hint: "Switch repository (Ctrl+O)",
                branch_picker_hint: "Switch or filter branch (Ctrl+T)",
                worktree_exit_hint: "Linked Worktree active — click to return to primary worktree",
                fetch_label: "Fetch",
                pull_label: "Pull",
                push_label: "Push",
                more_actions_hint: "Command Palette & repository actions (Ctrl+Shift+P)",
                tab_repos: "Repos",
                tab_changes: "Changes",
                tab_worktrees: "Worktrees",
                tab_stashes: "Stash",
                tab_prs: "PRs",
                branches_drawer_title: "Branches & Tags",
                branch_filter_placeholder: "Filter branches & tags...",
                section_head: "HEAD",
                section_local: "Local",
                section_remote: "Remote",
                section_tags: "Tags",
                section_favorites: "Favorites",
                upstream_label: "Upstream",
                upstream_none: "No upstream",
                upstream_bind_cta: "Set upstream",
                fetched_label: "Fetched",
                fetched_never: "Never",
                center_tab_log: "Log",
                center_tab_changes: "Changes",
                center_tab_commit_diff: "Commit Diff",
                center_tab_file_viewer: "File Viewer",
                center_tab_stash_diff: "Stash Diff",
                center_tab_pr_diff: "PR Diff",
                detach_branches_hint: "Toggle detached Branches column in Log (Ctrl+B)",
                toggle_sidebar_hint: "Toggle left sidebar (Ctrl+\\)",
                inspector_title: "Commit Inspector",
                inspector_copy_sha: "Copy SHA",
                inspector_parents: "Parents",
                inspector_refs: "Branches & Tags",
                inspector_changed_files: "Changed Files",
                inspector_dock_bottom: "Dock Bottom",
                inspector_dock_right: "Dock Right",
                action_cherry_pick: "Cherry-pick",
                action_revert: "Revert",
                action_checkout: "Checkout",
                action_open_diff: "Full Diff",
                command_palette_title: "Command Palette",
                command_palette_placeholder: "Type a command or shortcut...",
                repo_picker_placeholder: "Search repositories (recent first)...",
                branch_picker_placeholder: "Search local, remote branches or tags...",
                no_matches: "No matching items",
                confirm_cancel: "Cancel",
                confirm_proceed: "Confirm",
                status_ready: "Ready",
                status_idle: "Idle",
                status_bg_tasks: "Background tasks",
                commit_summary_placeholder: "Summary (50 chars recommended)...",
                commit_body_placeholder: "Extended description (optional)...",
                commit_button: "Commit",
                settings_title: "Appearance, Language & Typography",
                settings_theme: "Theme",
                settings_language: "Language",
                settings_ui_scale: "UI Scale",
                settings_typography: "Code Typography",
            },
            Locale::Tr => Self {
                app_title: "GitRust",
                rail_git: "Git Çalışma Alanı",
                rail_files: "Proje Dosyaları",
                rail_github: "GitHub ve PR'lar",
                rail_settings: "Ayarlar",
                repo_picker_hint: "Depo değiştir (Ctrl+O)",
                branch_picker_hint: "Branch değiştir veya filtrele (Ctrl+T)",
                worktree_exit_hint: "Bağlı Worktree aktif — ana çalışma ağacına dönmek için tıkla",
                fetch_label: "Fetch",
                pull_label: "Pull",
                push_label: "Push",
                more_actions_hint: "Komut Paleti ve depo aksiyonları (Ctrl+Shift+P)",
                tab_repos: "Depolar",
                tab_changes: "Değişiklik",
                tab_worktrees: "Worktree",
                tab_stashes: "Stash",
                tab_prs: "PR'lar",
                branches_drawer_title: "Branch ve Etiketler",
                branch_filter_placeholder: "Branch veya etiket filtrele...",
                section_head: "HEAD",
                section_local: "Yerel",
                section_remote: "Uzak",
                section_tags: "Etiketler",
                section_favorites: "Favoriler",
                upstream_label: "Upstream",
                upstream_none: "Upstream bağlı değil",
                upstream_bind_cta: "Upstream bağla",
                fetched_label: "Son Fetch",
                fetched_never: "Henüz yok",
                center_tab_log: "Geçmiş",
                center_tab_changes: "Değişiklikler",
                center_tab_commit_diff: "Commit Diff",
                center_tab_file_viewer: "Dosya Görüntüleyici",
                center_tab_stash_diff: "Stash Diff",
                center_tab_pr_diff: "PR Diff",
                detach_branches_hint: "Log içinde ayrı Branch sütununu aç/kapat (Ctrl+B)",
                toggle_sidebar_hint: "Sol kenar çubuğunu gizle/göster (Ctrl+\\)",
                inspector_title: "Commit Müfettişi",
                inspector_copy_sha: "SHA Kopyala",
                inspector_parents: "Ebeveynler",
                inspector_refs: "Branch ve Etiketler",
                inspector_changed_files: "Değişen Dosyalar",
                inspector_dock_bottom: "Alta Sabitle",
                inspector_dock_right: "Sağa Sabitle",
                action_cherry_pick: "Cherry-pick",
                action_revert: "Geri Al",
                action_checkout: "Geçiş Yap",
                action_open_diff: "Tam Diff",
                command_palette_title: "Komut Paleti",
                command_palette_placeholder: "Bir komut veya kısayol yazın...",
                repo_picker_placeholder: "Depo ara (son kullanılanlar üstte)...",
                branch_picker_placeholder: "Yerel, uzak branch veya etiket ara...",
                no_matches: "Eşleşen öğe bulunamadı",
                confirm_cancel: "Vazgeç",
                confirm_proceed: "Onayla",
                status_ready: "Hazır",
                status_idle: "Boşta",
                status_bg_tasks: "Arka plan görevleri",
                commit_summary_placeholder: "Özet (50 karakter önerilir)...",
                commit_body_placeholder: "Detaylı açıklama (isteğe bağlı)...",
                commit_button: "Commit",
                settings_title: "Görünüm, Dil ve Tipografi",
                settings_theme: "Tema",
                settings_language: "Dil",
                settings_ui_scale: "Arayüz Ölçeği",
                settings_typography: "Kod Tipografisi",
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_ui_strings_are_populated_for_en_and_tr() {
        let en = UiStrings::for_locale(Locale::En);
        let tr = UiStrings::for_locale(Locale::Tr);
        assert!(!en.tab_repos.is_empty());
        assert!(!tr.tab_repos.is_empty());
        assert_ne!(en.tab_changes, tr.tab_changes);
        assert_ne!(en.settings_title, tr.settings_title);
        assert_eq!(t(Locale::En, "Save", "Kaydet"), "Save");
        assert_eq!(t(Locale::Tr, "Save", "Kaydet"), "Kaydet");
    }
}
