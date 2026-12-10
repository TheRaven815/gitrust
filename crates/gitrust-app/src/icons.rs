//! Color-coded vector file & folder icon classification for 30+ languages and toolchains.
//!
//! Each icon entry carries a deterministic semantic color (RGBA hex), compact 1–3 char vector
//! badge glyph, language category, and vector shape kind so the UI can paint crisp, zero-asset
//! GPU-accelerated file badges at any DPI scale (`90%`–`130%`).

use std::path::Path;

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
}

impl FileIconSpec {
    const fn new(
        language: &'static str,
        badge: &'static str,
        color_hex: u32,
        light_color_hex: u32,
        shape: IconShape,
    ) -> Self {
        Self {
            language,
            badge,
            color_hex,
            light_color_hex,
            shape,
        }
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

/// Resolves a color-coded [`FileIconSpec`] from a file path or file name.
///
/// Supports 35+ languages, configuration formats, build scripts, and media/archive types.
#[allow(clippy::too_many_lines)]
pub fn icon_for_path(path: &str) -> FileIconSpec {
    let p = Path::new(path);
    let file_name = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_ascii_lowercase();

    // Exact special filenames first.
    match file_name.as_str() {
        "cargo.toml" | "cargo.lock" => {
            return FileIconSpec::new("Cargo", "CG", 0x00F9_7316, 0x00C2_410C, IconShape::Config);
        }
        "dockerfile"
        | "docker-compose.yml"
        | "docker-compose.yaml"
        | "compose.yml"
        | "compose.yaml" => {
            return FileIconSpec::new("Docker", "DK", 0x38_BD_F8, 0x02_84_C7, IconShape::Config);
        }
        "makefile" | "gnumakefile" | "cmakelists.txt" => {
            return FileIconSpec::new("Build", "MK", 0xF5_9E_0B, 0xB4_53_09, IconShape::Config);
        }
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitconfig" => {
            return FileIconSpec::new("Git", "GT", 0xFB_71_85, 0xE1_1D_48, IconShape::Git);
        }
        "license" | "license.md" | "license.txt" | "copying" => {
            return FileIconSpec::new("License", "LC", 0xFB_BF_24, 0xB4_53_09, IconShape::Document);
        }
        "readme.md" | "readme" | "changelog.md" | "roadmap.md" => {
            return FileIconSpec::new(
                "Documentation",
                "MD",
                0x60_A5_FA,
                0x1D_4E_D8,
                IconShape::Document,
            );
        }
        "package.json" | "tsconfig.json" => {
            return FileIconSpec::new(
                "Node Config",
                "JS",
                0x34_D3_99,
                0x04_78_57,
                IconShape::Config,
            );
        }
        "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "bun.lock" | "bun.lockb"
        | "poetry.lock" | "uv.lock" | "gemfile.lock" => {
            return FileIconSpec::new("Lockfile", "LK", 0x94_A3_B8, 0x47_55_69, IconShape::Lock);
        }
        _ => {}
    }

    if file_name.starts_with(".env") {
        return FileIconSpec::new("Env", "EV", 0xFA_CC_15, 0xA1_62_07, IconShape::Config);
    }

    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match ext.as_str() {
        // Systems & compiled languages
        "rs" => FileIconSpec::new("Rust", "RS", 0xFB_92_3C, 0xC2_41_0C, IconShape::Code),
        "c" | "h" => FileIconSpec::new("C", "C", 0x60_A5_FA, 0x1D_4E_D8, IconShape::Code),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => {
            FileIconSpec::new("C++", "C+", 0x3B_82_F6, 0x1E_40_AF, IconShape::Code)
        }
        "cs" | "csx" => FileIconSpec::new("C#", "C#", 0xA7_8B_FA, 0x6D_28_D9, IconShape::Code),
        "go" | "mod" | "sum" => {
            FileIconSpec::new("Go", "GO", 0x22_D3_EE, 0x0E_74_90, IconShape::Code)
        }
        "zig" => FileIconSpec::new("Zig", "ZG", 0xFB_BF_24, 0xB4_53_09, IconShape::Code),
        "swift" => FileIconSpec::new("Swift", "SW", 0xFB_71_85, 0xBE_12_3C, IconShape::Code),
        "java" => FileIconSpec::new("Java", "JV", 0xF8_71_71, 0xB9_1C_1C, IconShape::Code),
        "kt" | "kts" => FileIconSpec::new("Kotlin", "KT", 0xC0_84_FC, 0x7E_22_CE, IconShape::Code),
        "scala" | "sc" => FileIconSpec::new("Scala", "SC", 0xF4_3F_5E, 0xBE_12_3C, IconShape::Code),
        "dart" => FileIconSpec::new("Dart", "DT", 0x38_BD_F8, 0x03_69_A1, IconShape::Code),
        "hs" | "lhs" => FileIconSpec::new("Haskell", "HS", 0xA7_8B_FA, 0x5B_21_B6, IconShape::Code),
        "ex" | "exs" => FileIconSpec::new("Elixir", "EX", 0xC0_84_FC, 0x6B_21_A8, IconShape::Code),
        "erl" | "hrl" => FileIconSpec::new("Erlang", "ER", 0xFB_71_85, 0x9F_12_39, IconShape::Code),

        // Web & scripting languages
        "ts" | "mts" | "cts" => {
            FileIconSpec::new("TypeScript", "TS", 0x38_BD_F8, 0x03_69_A1, IconShape::Code)
        }
        "tsx" => FileIconSpec::new("React TSX", "TX", 0x22_D3_EE, 0x0E_74_90, IconShape::Code),
        "js" | "mjs" | "cjs" => {
            FileIconSpec::new("JavaScript", "JS", 0xFA_CC_15, 0xA1_62_07, IconShape::Code)
        }
        "jsx" => FileIconSpec::new("React JSX", "JX", 0xFD_E0_47, 0x85_4D_0E, IconShape::Code),
        "vue" => FileIconSpec::new("Vue", "VU", 0x34_D3_99, 0x04_78_57, IconShape::Markup),
        "svelte" => FileIconSpec::new("Svelte", "SV", 0xFB_92_3C, 0xC2_41_0C, IconShape::Markup),
        "astro" => FileIconSpec::new("Astro", "AS", 0xF4_72_B6, 0xBE_18_5D, IconShape::Markup),
        "py" | "pyi" | "pyw" => {
            FileIconSpec::new("Python", "PY", 0x60_A5_FA, 0x1D_4E_D8, IconShape::Code)
        }
        "rb" | "rake" | "gemspec" => {
            FileIconSpec::new("Ruby", "RB", 0xFB_71_85, 0xBE_12_3C, IconShape::Code)
        }
        "php" => FileIconSpec::new("PHP", "PH", 0x81_8C_F8, 0x43_38_CA, IconShape::Code),
        "lua" => FileIconSpec::new("Lua", "LU", 0x60_A5_FA, 0x1E_40_AF, IconShape::Code),
        "r" => FileIconSpec::new("R", "R", 0x38_BD_F8, 0x03_69_A1, IconShape::Code),
        "pl" | "pm" => FileIconSpec::new("Perl", "PL", 0x67_E8_F9, 0x0E_74_90, IconShape::Code),

        // Markup, styles & shaders
        "html" | "htm" => {
            FileIconSpec::new("HTML", "HT", 0xFB_92_3C, 0xC2_41_0C, IconShape::Markup)
        }
        "css" => FileIconSpec::new("CSS", "CS", 0x38_BD_F8, 0x03_69_A1, IconShape::Markup),
        "scss" | "sass" | "less" => FileIconSpec::new(
            "Stylesheet",
            "SC",
            0xF4_72_B6,
            0xBE_18_5D,
            IconShape::Markup,
        ),
        "xml" | "xaml" | "plist" => {
            FileIconSpec::new("XML", "XM", 0xFB_BF_24, 0xB4_53_09, IconShape::Markup)
        }
        "wgsl" | "glsl" | "hlsl" | "metal" => {
            FileIconSpec::new("Shader", "SH", 0x2D_D4_BF, 0x0F_76_6E, IconShape::Code)
        }

        // Data, query & config
        "json" | "jsonc" | "json5" => {
            FileIconSpec::new("JSON", "{}", 0xFA_CC_15, 0xA1_62_07, IconShape::Data)
        }
        "yaml" | "yml" => {
            FileIconSpec::new("YAML", "YM", 0xFB_71_85, 0xBE_12_3C, IconShape::Config)
        }
        "toml" => FileIconSpec::new("TOML", "TM", 0xFB_92_3C, 0xC2_41_0C, IconShape::Config),
        "ini" | "cfg" | "conf" | "properties" => {
            FileIconSpec::new("Config", "CF", 0x94_A3_B8, 0x47_55_69, IconShape::Config)
        }
        "sql" | "sqlite" | "db" => {
            FileIconSpec::new("SQL", "SQ", 0x2D_D4_BF, 0x0F_76_6E, IconShape::Data)
        }
        "graphql" | "gql" => {
            FileIconSpec::new("GraphQL", "GQ", 0xF4_72_B6, 0xBE_18_5D, IconShape::Data)
        }
        "proto" => FileIconSpec::new("Protobuf", "PB", 0x34_D3_99, 0x04_78_57, IconShape::Data),
        "csv" | "tsv" => FileIconSpec::new("Table", "CV", 0x34_D3_99, 0x04_78_57, IconShape::Data),
        "tf" | "tfvars" | "hcl" => {
            FileIconSpec::new("Terraform", "TF", 0xA7_8B_FA, 0x6D_28_D9, IconShape::Config)
        }
        "nix" => FileIconSpec::new("Nix", "NX", 0x60_A5_FA, 0x1D_4E_D8, IconShape::Config),

        // Shell & scripts
        "sh" | "bash" | "zsh" | "fish" => {
            FileIconSpec::new("Shell", "$_", 0x34_D3_99, 0x04_78_57, IconShape::Terminal)
        }
        "ps1" | "psm1" | "psd1" => FileIconSpec::new(
            "PowerShell",
            "PS",
            0x60_A5_FA,
            0x1D_4E_D8,
            IconShape::Terminal,
        ),
        "bat" | "cmd" => {
            FileIconSpec::new("Batch", "CM", 0x94_A3_B8, 0x47_55_69, IconShape::Terminal)
        }

        // Docs & text
        "md" | "mdx" | "markdown" => FileIconSpec::new(
            "Markdown",
            "MD",
            0x60_A5_FA,
            0x1D_4E_D8,
            IconShape::Document,
        ),
        "txt" | "log" | "rst" | "adoc" => {
            FileIconSpec::new("Text", "TX", 0x94_A3_B8, 0x47_55_69, IconShape::Document)
        }
        "pdf" => FileIconSpec::new("PDF", "PD", 0xF8_71_71, 0xB9_1C_1C, IconShape::Document),

        // Media & archives
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "avif" => {
            FileIconSpec::new("Image", "IM", 0x2D_D4_BF, 0x0F_76_6E, IconShape::Image)
        }
        "svg" => FileIconSpec::new("SVG", "SG", 0xFB_BF_24, 0xB4_53_09, IconShape::Image),
        "zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" => {
            FileIconSpec::new("Archive", "AR", 0xC0_84_FC, 0x7E_22_CE, IconShape::Archive)
        }
        "wasm" | "dll" | "exe" | "so" | "dylib" | "bin" => {
            FileIconSpec::new("Binary", "01", 0x94_A3_B8, 0x47_55_69, IconShape::Binary)
        }

        // Default generic file
        _ => FileIconSpec::new("File", "FL", 0x94_A3_B8, 0x64_74_8B, IconShape::Document),
    }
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
    }
}
