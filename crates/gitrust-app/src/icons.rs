//! Color-coded vector file & folder icon classification for 30+ languages and toolchains.
//!
//! Each icon entry carries a deterministic semantic color (RGBA hex), compact 1–3 char vector
//! badge glyph, language category, and vector shape kind so the UI can paint crisp, zero-asset
//! GPU-accelerated file badges at any DPI scale (`90%`–`130%`).

use crate::components::ui_icons::UiIcon;

/// Visual shape hint rendered alongside the color-coded badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconShape {
    Code,
    Config,
    Markup,
    Data,
    Image,
    Archive,
    Document,
    Terminal,
    Lock,
    Git,
    FolderClosed,
    FolderOpen,
    Binary,
}

/// Complete visual specification for a file or folder icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIconSpec {
    /// Short human-readable language or file type label (e.g., `"Rust"`, `"TypeScript"`).
    pub language: &'static str,
    /// Compact monochrome/tinted emblem text (`"RS"`, `"TS"`, `"PY"`, etc.).
    pub badge: &'static str,
    /// Accent color in `0xRRGGBB` format (adapted for both Dark and Light themes).
    pub color_hex: u32,
    /// Secondary dark-mode / light-mode high-contrast color in `0xRRGGBB`.
    pub light_color_hex: u32,
    /// Vector silhouette shape.
    pub shape: IconShape,
    /// Embedded monochrome SVG icon variant corresponding to this file/folder type.
    pub ui_icon: UiIcon,
}

impl FileIconSpec {
    const fn new(
        language: &'static str,
        badge: &'static str,
        color_hex: u32,
        light_color_hex: u32,
        shape: IconShape,
    ) -> Self {
        let ui_icon = match shape {
            IconShape::Code => UiIcon::FileCode,
            IconShape::Config => UiIcon::FileConfig,
            IconShape::Markup => UiIcon::FileMarkup,
            IconShape::Data => UiIcon::FileDatabase,
            IconShape::Image => UiIcon::FileImage,
            IconShape::Archive => UiIcon::FileArchive,
            IconShape::Document => UiIcon::FileDocument,
            IconShape::Terminal => UiIcon::FileTerminal,
            IconShape::Lock => UiIcon::FileLock,
            IconShape::Git => UiIcon::FileGit,
            IconShape::FolderClosed => UiIcon::Folder,
            IconShape::FolderOpen => UiIcon::FolderOpen,
            IconShape::Binary => UiIcon::FileBinary,
        };
        Self {
            language,
            badge,
            color_hex,
            light_color_hex,
            shape,
            ui_icon,
        }
    }

    const fn with_ui_icon(mut self, ui_icon: UiIcon) -> Self {
        self.ui_icon = ui_icon;
        self
    }

    /// Picks the optimal hex color for the current theme polarity.
    pub const fn hex_for_theme(self, is_dark: bool) -> u32 {
        if is_dark {
            self.color_hex
        } else {
            self.light_color_hex
        }
    }
}

/// Folder icon specification (open or closed).
pub const fn folder_icon(expanded: bool) -> FileIconSpec {
    if expanded {
        FileIconSpec::new("Folder", "▾", 0x38_BD_F8, 0x02_84_C7, IconShape::FolderOpen)
    } else {
        FileIconSpec::new(
            "Folder",
            "▸",
            0x60_A5_FA,
            0x25_63_EB,
            IconShape::FolderClosed,
        )
    }
}

fn eq_any_ascii_ci(value: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|c| value.eq_ignore_ascii_case(c))
}

/// Resolves a color-coded [`FileIconSpec`] (including its [`UiIcon`]) from a file path or file
/// name with zero heap allocations.
///
/// Supports 35+ languages, configuration formats, build scripts, and media/archive types.
#[allow(clippy::too_many_lines)]
pub fn icon_for_path(path: &str) -> FileIconSpec {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);

    // Exact special filenames first (zero-allocation ASCII case-insensitive matching).
    if file_name.eq_ignore_ascii_case("cargo.toml") {
        return FileIconSpec::new("Cargo", "CG", 0x00F9_7316, 0x00C2_410C, IconShape::Config)
            .with_ui_icon(UiIcon::FileRust);
    }
    if file_name.eq_ignore_ascii_case("cargo.lock") {
        return FileIconSpec::new("Cargo", "CG", 0x00F9_7316, 0x00C2_410C, IconShape::Lock)
            .with_ui_icon(UiIcon::FileLock);
    }
    if eq_any_ascii_ci(
        file_name,
        &[
            "dockerfile",
            "containerfile",
            "docker-compose.yml",
            "docker-compose.yaml",
            "compose.yml",
            "compose.yaml",
        ],
    ) {
        return FileIconSpec::new("Docker", "DK", 0x38_BD_F8, 0x02_84_C7, IconShape::Config)
            .with_ui_icon(UiIcon::FileDocker);
    }
    if eq_any_ascii_ci(file_name, &["makefile", "gnumakefile", "cmakelists.txt"]) {
        return FileIconSpec::new("Build", "MK", 0xF5_9E_0B, 0xB4_53_09, IconShape::Config);
    }
    if eq_any_ascii_ci(
        file_name,
        &[".gitignore", ".gitattributes", ".gitmodules", ".gitconfig"],
    ) {
        return FileIconSpec::new("Git", "GT", 0xFB_71_85, 0xE1_1D_48, IconShape::Git);
    }
    if eq_any_ascii_ci(
        file_name,
        &["license", "license.md", "license.txt", "copying"],
    ) {
        return FileIconSpec::new("License", "LC", 0xFB_BF_24, 0xB4_53_09, IconShape::Document);
    }
    if eq_any_ascii_ci(
        file_name,
        &["readme.md", "readme", "changelog.md", "roadmap.md"],
    ) {
        return FileIconSpec::new(
            "Documentation",
            "MD",
            0x60_A5_FA,
            0x1D_4E_D8,
            IconShape::Document,
        )
        .with_ui_icon(UiIcon::FileMarkdown);
    }
    if eq_any_ascii_ci(file_name, &["package.json", "tsconfig.json"]) {
        return FileIconSpec::new(
            "Node Config",
            "JS",
            0x34_D3_99,
            0x04_78_57,
            IconShape::Config,
        )
        .with_ui_icon(UiIcon::FileJson);
    }
    if eq_any_ascii_ci(
        file_name,
        &[
            "package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "bun.lock",
            "bun.lockb",
            "poetry.lock",
            "uv.lock",
            "gemfile.lock",
        ],
    ) {
        return FileIconSpec::new("Lockfile", "LK", 0x94_A3_B8, 0x47_55_69, IconShape::Lock);
    }

    if file_name.len() >= 4
        && file_name.is_char_boundary(4)
        && file_name[..4].eq_ignore_ascii_case(".env")
    {
        return FileIconSpec::new("Env", "EV", 0xFA_CC_15, 0xA1_62_07, IconShape::Config);
    }

    let ext = file_name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or("", |(_, e)| e);

    // Systems & compiled languages
    if ext.eq_ignore_ascii_case("rs") {
        return FileIconSpec::new("Rust", "RS", 0xFB_92_3C, 0xC2_41_0C, IconShape::Code)
            .with_ui_icon(UiIcon::FileRust);
    }
    if eq_any_ascii_ci(ext, &["c", "h"]) {
        return FileIconSpec::new("C", "C", 0x60_A5_FA, 0x1D_4E_D8, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["cc", "cpp", "cxx", "hpp", "hh", "hxx"]) {
        return FileIconSpec::new("C++", "C+", 0x3B_82_F6, 0x1E_40_AF, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["cs", "csx"]) {
        return FileIconSpec::new("C#", "C#", 0xA7_8B_FA, 0x6D_28_D9, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["go", "mod", "sum"]) {
        return FileIconSpec::new("Go", "GO", 0x22_D3_EE, 0x0E_74_90, IconShape::Code);
    }
    if ext.eq_ignore_ascii_case("zig") {
        return FileIconSpec::new("Zig", "ZG", 0xFB_BF_24, 0xB4_53_09, IconShape::Code);
    }
    if ext.eq_ignore_ascii_case("swift") {
        return FileIconSpec::new("Swift", "SW", 0xFB_71_85, 0xBE_12_3C, IconShape::Code);
    }
    if ext.eq_ignore_ascii_case("java") {
        return FileIconSpec::new("Java", "JV", 0xF8_71_71, 0xB9_1C_1C, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["kt", "kts"]) {
        return FileIconSpec::new("Kotlin", "KT", 0xC0_84_FC, 0x7E_22_CE, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["scala", "sc"]) {
        return FileIconSpec::new("Scala", "SC", 0xF4_3F_5E, 0xBE_12_3C, IconShape::Code);
    }
    if ext.eq_ignore_ascii_case("dart") {
        return FileIconSpec::new("Dart", "DT", 0x38_BD_F8, 0x03_69_A1, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["hs", "lhs"]) {
        return FileIconSpec::new("Haskell", "HS", 0xA7_8B_FA, 0x5B_21_B6, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["ex", "exs"]) {
        return FileIconSpec::new("Elixir", "EX", 0xC0_84_FC, 0x6B_21_A8, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["erl", "hrl"]) {
        return FileIconSpec::new("Erlang", "ER", 0xFB_71_85, 0x9F_12_39, IconShape::Code);
    }

    // Web & scripting languages
    if eq_any_ascii_ci(ext, &["ts", "mts", "cts"]) {
        return FileIconSpec::new("TypeScript", "TS", 0x38_BD_F8, 0x03_69_A1, IconShape::Code)
            .with_ui_icon(UiIcon::FileScript);
    }
    if ext.eq_ignore_ascii_case("tsx") {
        return FileIconSpec::new("React TSX", "TX", 0x22_D3_EE, 0x0E_74_90, IconShape::Code)
            .with_ui_icon(UiIcon::FileScript);
    }
    if eq_any_ascii_ci(ext, &["js", "mjs", "cjs"]) {
        return FileIconSpec::new("JavaScript", "JS", 0xFA_CC_15, 0xA1_62_07, IconShape::Code)
            .with_ui_icon(UiIcon::FileScript);
    }
    if ext.eq_ignore_ascii_case("jsx") {
        return FileIconSpec::new("React JSX", "JX", 0xFD_E0_47, 0x85_4D_0E, IconShape::Code)
            .with_ui_icon(UiIcon::FileScript);
    }
    if ext.eq_ignore_ascii_case("vue") {
        return FileIconSpec::new("Vue", "VU", 0x34_D3_99, 0x04_78_57, IconShape::Markup);
    }
    if ext.eq_ignore_ascii_case("svelte") {
        return FileIconSpec::new("Svelte", "SV", 0xFB_92_3C, 0xC2_41_0C, IconShape::Markup);
    }
    if ext.eq_ignore_ascii_case("astro") {
        return FileIconSpec::new("Astro", "AS", 0xF4_72_B6, 0xBE_18_5D, IconShape::Markup);
    }
    if eq_any_ascii_ci(ext, &["py", "pyi", "pyw"]) {
        return FileIconSpec::new("Python", "PY", 0x60_A5_FA, 0x1D_4E_D8, IconShape::Code)
            .with_ui_icon(UiIcon::FilePython);
    }
    if eq_any_ascii_ci(ext, &["rb", "rake", "gemspec"]) {
        return FileIconSpec::new("Ruby", "RB", 0xFB_71_85, 0xBE_12_3C, IconShape::Code);
    }
    if ext.eq_ignore_ascii_case("php") {
        return FileIconSpec::new("PHP", "PH", 0x81_8C_F8, 0x43_38_CA, IconShape::Code);
    }
    if ext.eq_ignore_ascii_case("lua") {
        return FileIconSpec::new("Lua", "LU", 0x60_A5_FA, 0x1E_40_AF, IconShape::Code);
    }
    if ext.eq_ignore_ascii_case("r") {
        return FileIconSpec::new("R", "R", 0x38_BD_F8, 0x03_69_A1, IconShape::Code);
    }
    if eq_any_ascii_ci(ext, &["pl", "pm"]) {
        return FileIconSpec::new("Perl", "PL", 0x67_E8_F9, 0x0E_74_90, IconShape::Code);
    }

    // Markup, styles & shaders
    if eq_any_ascii_ci(ext, &["html", "htm"]) {
        return FileIconSpec::new("HTML", "HT", 0xFB_92_3C, 0xC2_41_0C, IconShape::Markup);
    }
    if ext.eq_ignore_ascii_case("css") {
        return FileIconSpec::new("CSS", "CS", 0x38_BD_F8, 0x03_69_A1, IconShape::Markup)
            .with_ui_icon(UiIcon::FileStyle);
    }
    if eq_any_ascii_ci(ext, &["scss", "sass", "less"]) {
        return FileIconSpec::new(
            "Stylesheet",
            "SC",
            0xF4_72_B6,
            0xBE_18_5D,
            IconShape::Markup,
        )
        .with_ui_icon(UiIcon::FileStyle);
    }
    if eq_any_ascii_ci(ext, &["xml", "xaml", "plist"]) {
        return FileIconSpec::new("XML", "XM", 0xFB_BF_24, 0xB4_53_09, IconShape::Markup);
    }
    if eq_any_ascii_ci(ext, &["wgsl", "glsl", "hlsl", "metal"]) {
        return FileIconSpec::new("Shader", "SH", 0x2D_D4_BF, 0x0F_76_6E, IconShape::Code);
    }

    // Data, query & config
    if eq_any_ascii_ci(ext, &["json", "jsonc", "json5"]) {
        return FileIconSpec::new("JSON", "{}", 0xFA_CC_15, 0xA1_62_07, IconShape::Data)
            .with_ui_icon(UiIcon::FileJson);
    }
    if eq_any_ascii_ci(ext, &["yaml", "yml"]) {
        return FileIconSpec::new("YAML", "YM", 0xFB_71_85, 0xBE_12_3C, IconShape::Config);
    }
    if ext.eq_ignore_ascii_case("toml") {
        return FileIconSpec::new("TOML", "TM", 0xFB_92_3C, 0xC2_41_0C, IconShape::Config);
    }
    if eq_any_ascii_ci(ext, &["ini", "cfg", "conf", "properties"]) {
        return FileIconSpec::new("Config", "CF", 0x94_A3_B8, 0x47_55_69, IconShape::Config);
    }
    if eq_any_ascii_ci(ext, &["sql", "sqlite", "db"]) {
        return FileIconSpec::new("SQL", "SQ", 0x2D_D4_BF, 0x0F_76_6E, IconShape::Data);
    }
    if eq_any_ascii_ci(ext, &["graphql", "gql"]) {
        return FileIconSpec::new("GraphQL", "GQ", 0xF4_72_B6, 0xBE_18_5D, IconShape::Data);
    }
    if ext.eq_ignore_ascii_case("proto") {
        return FileIconSpec::new("Protobuf", "PB", 0x34_D3_99, 0x04_78_57, IconShape::Data);
    }
    if eq_any_ascii_ci(ext, &["csv", "tsv"]) {
        return FileIconSpec::new("Table", "CV", 0x34_D3_99, 0x04_78_57, IconShape::Data);
    }
    if eq_any_ascii_ci(ext, &["tf", "tfvars", "hcl"]) {
        return FileIconSpec::new("Terraform", "TF", 0xA7_8B_FA, 0x6D_28_D9, IconShape::Config);
    }
    if ext.eq_ignore_ascii_case("nix") {
        return FileIconSpec::new("Nix", "NX", 0x60_A5_FA, 0x1D_4E_D8, IconShape::Config);
    }

    // Shell & scripts
    if eq_any_ascii_ci(ext, &["sh", "bash", "zsh", "fish"]) {
        return FileIconSpec::new("Shell", "$_", 0x34_D3_99, 0x04_78_57, IconShape::Terminal);
    }
    if eq_any_ascii_ci(ext, &["ps1", "psm1", "psd1"]) {
        return FileIconSpec::new(
            "PowerShell",
            "PS",
            0x60_A5_FA,
            0x1D_4E_D8,
            IconShape::Terminal,
        );
    }
    if eq_any_ascii_ci(ext, &["bat", "cmd"]) {
        return FileIconSpec::new("Batch", "CM", 0x94_A3_B8, 0x47_55_69, IconShape::Terminal);
    }

    // Docs & text
    if eq_any_ascii_ci(ext, &["md", "mdx", "markdown"]) {
        return FileIconSpec::new(
            "Markdown",
            "MD",
            0x60_A5_FA,
            0x1D_4E_D8,
            IconShape::Document,
        )
        .with_ui_icon(UiIcon::FileMarkdown);
    }
    if eq_any_ascii_ci(ext, &["txt", "log", "rst", "adoc"]) {
        return FileIconSpec::new("Text", "TX", 0x94_A3_B8, 0x47_55_69, IconShape::Document);
    }
    if ext.eq_ignore_ascii_case("pdf") {
        return FileIconSpec::new("PDF", "PD", 0xF8_71_71, 0xB9_1C_1C, IconShape::Document);
    }

    // Media & archives
    if eq_any_ascii_ci(
        ext,
        &["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "avif"],
    ) {
        return FileIconSpec::new("Image", "IM", 0x2D_D4_BF, 0x0F_76_6E, IconShape::Image);
    }
    if ext.eq_ignore_ascii_case("svg") {
        return FileIconSpec::new("SVG", "SG", 0xFB_BF_24, 0xB4_53_09, IconShape::Image);
    }
    if eq_any_ascii_ci(ext, &["zip", "tar", "gz", "xz", "zst", "7z", "rar"]) {
        return FileIconSpec::new("Archive", "AR", 0xC0_84_FC, 0x7E_22_CE, IconShape::Archive);
    }
    if eq_any_ascii_ci(ext, &["wasm", "dll", "exe", "so", "dylib", "bin"]) {
        return FileIconSpec::new("Binary", "01", 0x94_A3_B8, 0x47_55_69, IconShape::Binary);
    }

    // Default generic file
    FileIconSpec::new("File", "FL", 0x94_A3_B8, 0x64_74_8B, IconShape::Document)
        .with_ui_icon(UiIcon::File)
}

/// Number of distinct language / format categories covered by [`icon_for_path`].
pub const SUPPORTED_ICON_LANGUAGES: usize = 42;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_diverse_languages_and_special_files() {
        let cases = [
            ("src/main.rs", "Rust", "RS"),
            ("web/App.tsx", "React TSX", "TX"),
            ("scripts/deploy.ps1", "PowerShell", "PS"),
            ("db/schema.sql", "SQL", "SQ"),
            ("Dockerfile", "Docker", "DK"),
            (".gitignore", "Git", "GT"),
            ("Cargo.toml", "Cargo", "CG"),
            ("package-lock.json", "Lockfile", "LK"),
            ("assets/logo.svg", "SVG", "SG"),
            ("infra/main.tf", "Terraform", "TF"),
            ("shaders/diff.wgsl", "Shader", "SH"),
            ("docs/README.md", "Documentation", "MD"),
            (".env.local", "Env", "EV"),
        ];

        for (path, expected_lang, expected_badge) in cases {
            let spec = icon_for_path(path);
            assert_eq!(spec.language, expected_lang, "path={path}");
            assert_eq!(spec.badge, expected_badge, "path={path}");
        }
    }

    #[test]
    fn folder_icons_distinguish_open_and_closed() {
        assert_eq!(folder_icon(false).shape, IconShape::FolderClosed);
        assert_eq!(folder_icon(true).shape, IconShape::FolderOpen);
    }

    #[test]
    fn theme_colors_and_fallback_generic_file_spec_work() {
        let rs = icon_for_path("lib.rs");
        assert_eq!(rs.hex_for_theme(true), rs.color_hex);
        assert_eq!(rs.hex_for_theme(false), rs.light_color_hex);

        let unknown = icon_for_path("mystery.zzzz");
        assert_eq!(unknown.badge, "FL");
        assert_eq!(unknown.shape, IconShape::Document);

        let bin = icon_for_path("module.wasm");
        assert_eq!(bin.shape, IconShape::Binary);
        assert_eq!(bin.ui_icon, UiIcon::FileBinary);

        let cargo_lock = icon_for_path("Cargo.lock");
        assert_eq!(cargo_lock.shape, IconShape::Lock);
        assert_eq!(cargo_lock.ui_icon, UiIcon::FileLock);

        let containerfile = icon_for_path("deploy/Containerfile");
        assert_eq!(containerfile.language, "Docker");
        assert_eq!(containerfile.ui_icon, UiIcon::FileDocker);
    }
}
