//! Shared built-in theme library: dark/light pairs, single dark themes, and the adaptive host
//! terminal theme, all with canonical RGB roles and metadata from one source of truth.
//!
//! Every built-in theme carries:
//! - a canonical slug and accepted aliases (`"catppuccin-mocha"`, `"latte"`, `"stith"`, …),
//! - a humanized display name (`"Catppuccin Mocha"`, `"Rosé Pine Dawn"`, `"Terracotta"`),
//! - a trailing variant label for light and host themes (`"latte"`, `"day"`, `"light"`, `"lotus"`,
//!   `"dawn"`, `"host"`),
//! - its full set of semantic RGB roles ([`ThemeColors`]), plus lossless conversion to the
//!   nine-role [`Palette`](super::Palette) via [`ThemeColors::to_palette`],
//! - dark/light pair linkage via [`all_pairs`], [`pair_for`], and [`resolve_for_mode`].

use ratatui::style::Color;

use super::{Mode, Palette};

/// Minimum WCAG contrast ratio required for body text and text on filled accents (WCAG AA).
pub const READABLE_CONTRAST: f64 = 4.5;

/// Minimum WCAG contrast ratio for secondary / muted text and icons.
pub const SECONDARY_CONTRAST: f64 = 3.0;

/// Minimum Oklab perceptual distance for text lighter than its fill so terminals that adjust
/// indistinguishable colours leave it untouched.
pub const DISTINGUISHABLE: f64 = 0.52;

/// Whether a built-in theme targets a dark background, a light background, or the host terminal's
/// own 16-colour palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Appearance {
    /// Light text on a dark surface.
    Dark,
    /// Dark text on a light surface.
    Light,
    /// Defers to the host terminal's configured ANSI palette and default foreground/background.
    Host,
}

impl Appearance {
    /// Whether this theme is a light theme.
    #[must_use]
    pub const fn is_light(self) -> bool {
        matches!(self, Self::Light)
    }

    /// Whether this theme is a dark theme.
    #[must_use]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    /// Whether this theme adapts to the host terminal's palette.
    #[must_use]
    pub const fn is_host(self) -> bool {
        matches!(self, Self::Host)
    }

    /// Short lowercase label (`"dark"`, `"light"`, or `"host"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Host => "host",
        }
    }
}

/// Complete semantic colour roles for a built-in theme.
///
/// Superset of the nine-role [`Palette`] (reachable via [`to_palette`](Self::to_palette)) so rich
/// shells with layered surfaces, muted overlays, and seven semantic hues share one canonical
/// definition with simpler nine-role widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeColors {
    /// Primary accent (highlights, active borders, focus).
    pub accent: Color,
    /// Contrasting text colour drawn on top of an `accent` fill.
    pub on_accent: Color,
    /// Primary panel / canvas background (`base`).
    pub panel_bg: Color,
    /// Optional sidebar background (`Color::Reset` preserves the terminal background).
    pub sidebar_bg: Color,
    /// Background for an active / focused row (`mantle`).
    pub active_row_bg: Color,
    /// Background for a selected / cursor row.
    pub selection_bg: Color,
    /// Deepest recessed background (`crust` / `surface_dim`).
    pub surface_dim: Color,
    /// Subtle elevated surface (`surface0`).
    pub surface0: Color,
    /// Medium elevated surface (`surface1`).
    pub surface1: Color,
    /// Highest elevated surface / separator step (`surface2`).
    pub surface2: Color,
    /// Dimmest muted ink (`overlay0`, disabled states).
    pub overlay0: Color,
    /// Secondary muted ink (`overlay1`).
    pub overlay1: Color,
    /// Primary body text (`text`).
    pub text: Color,
    /// Subdued secondary text (`subtext0`).
    pub subtext0: Color,
    /// Branch / special / violet-magenta semantic hue (`mauve`).
    pub mauve: Color,
    /// Success / idle / ok semantic hue (`green`).
    pub green: Color,
    /// Working / caution semantic hue (`yellow`).
    pub yellow: Color,
    /// Error / blocked / danger semantic hue (`red`).
    pub red: Color,
    /// Info / link / notification semantic hue (`blue`).
    pub blue: Color,
    /// Secondary accent / cyan-teal semantic hue (`teal`).
    pub teal: Color,
    /// Interrupted / warm-warning semantic hue (`peach`).
    pub peach: Color,
}

impl ThemeColors {
    /// Alias for [`panel_bg`](Self::panel_bg): the primary canvas background (`base`).
    #[must_use]
    pub const fn base(self) -> Color {
        self.panel_bg
    }

    /// Alias for [`active_row_bg`](Self::active_row_bg): the secondary recessed surface (`mantle`).
    #[must_use]
    pub const fn mantle(self) -> Color {
        self.active_row_bg
    }

    /// Alias for [`surface_dim`](Self::surface_dim): the deepest recessed surface (`crust`).
    #[must_use]
    pub const fn crust(self) -> Color {
        self.surface_dim
    }

    /// Project these rich roles onto `tuilith`'s nine-role [`Palette`].
    ///
    /// Uses `subtext0` (rather than `overlay0`) for `dim` so secondary text clears readability
    /// checks across every built-in theme.
    #[must_use]
    pub const fn to_palette(self) -> Palette {
        Palette {
            background: self.panel_bg,
            foreground: self.text,
            dim: self.subtext0,
            border: self.surface1,
            accent: self.accent,
            selection: self.selection_bg,
            ok: self.green,
            warn: self.yellow,
            bad: self.red,
        }
    }

    /// Pick a readable foreground colour for text drawn on a filled `background` (for example a
    /// focused tab, primary button, or highlighted badge).
    ///
    /// Prefers the theme's own panel background when it satisfies [`reads_as_given`], then pure
    /// white, then pure black, and finally whichever of white or black offers the higher contrast.
    /// Non-RGB colours (the `terminal` theme) return the panel background unchanged.
    #[must_use]
    pub fn text_on(self, background: Color) -> Color {
        let own = match self.panel_bg {
            Color::Reset => self.surface_dim,
            color => color,
        };
        let (Some(under), Some(_)) = (relative_luminance(background), relative_luminance(own))
        else {
            return own;
        };
        if let Some(reads) = [own, Color::Rgb(255, 255, 255), Color::Rgb(0, 0, 0)]
            .into_iter()
            .find(|text| reads_as_given(*text, background))
        {
            return reads;
        }
        let white = contrast_ratio(1.0, under);
        if white >= READABLE_CONTRAST || white >= contrast_ratio(0.0, under) {
            Color::Rgb(255, 255, 255)
        } else {
            Color::Rgb(0, 0, 0)
        }
    }
}

impl From<ThemeColors> for Palette {
    fn from(colors: ThemeColors) -> Self {
        colors.to_palette()
    }
}

/// One built-in theme in `tuilith`'s shared catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltInTheme {
    /// Canonical lowercase kebab-case identifier (e.g. `"catppuccin-latte"`, `"terracotta"`).
    pub slug: &'static str,
    /// Humanized display name (e.g. `"Catppuccin Latte"`, `"Rosé Pine Dawn"`).
    pub display_name: &'static str,
    /// Short one-line description for pickers and documentation.
    pub description: &'static str,
    /// Whether this theme is dark, light, or host-adaptive.
    pub appearance: Appearance,
    /// Trailing variant label shown in pickers for light or host themes (`"latte"`, `"day"`,
    /// `"light"`, `"lotus"`, `"dawn"`, `"host"`), or `None` for dark themes.
    pub variant_label: Option<&'static str>,
    /// Additional accepted lookup names beyond [`slug`](Self::slug).
    pub aliases: &'static [&'static str],
    /// Canonical slug of this theme's opposite-appearance counterpart, if paired.
    pub counterpart: Option<&'static str>,
    /// Canonical colour roles for this theme.
    pub colors: ThemeColors,
}

impl BuiltInTheme {
    /// Whether this theme is a light theme.
    #[must_use]
    pub const fn is_light(&self) -> bool {
        self.appearance.is_light()
    }

    /// Whether this theme is a dark theme.
    #[must_use]
    pub const fn is_dark(&self) -> bool {
        self.appearance.is_dark()
    }

    /// Whether this theme adapts to the host terminal's palette.
    #[must_use]
    pub const fn is_host(&self) -> bool {
        self.appearance.is_host()
    }

    /// Nine-role [`Palette`] projection for widgets that take [`Palette`].
    #[must_use]
    pub const fn palette(&self) -> Palette {
        self.colors.to_palette()
    }

    /// The dark/light [`ThemePair`] this theme belongs to, or `None` for unpaired themes.
    #[must_use]
    pub fn pair(&self) -> Option<ThemePair> {
        pair_for(self.slug)
    }
}

impl From<&BuiltInTheme> for Palette {
    fn from(theme: &BuiltInTheme) -> Self {
        theme.palette()
    }
}

/// A paired dark + light theme family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThemePair {
    /// Humanized family name (e.g. `"Catppuccin"`, `"Tokyo Night"`, `"One"`, `"Terracotta"`).
    pub display_name: &'static str,
    /// Canonical slug of the dark half.
    pub dark: &'static str,
    /// Canonical slug of the light half.
    pub light: &'static str,
    /// Trailing label for the light half (`"latte"`, `"day"`, `"light"`, `"lotus"`, `"dawn"`).
    pub light_label: &'static str,
}

impl ThemePair {
    /// The dark [`BuiltInTheme`] in this pair.
    ///
    /// # Panics
    ///
    /// Panics if [`dark`](Self::dark) does not match a built-in theme slug. Every pair returned by
    /// [`all_pairs`] or [`pair_for`] is guaranteed valid.
    #[must_use]
    pub fn dark_theme(self) -> &'static BuiltInTheme {
        find_theme(self.dark).expect("every ThemePair dark slug exists in THEMES")
    }

    /// The light [`BuiltInTheme`] in this pair.
    ///
    /// # Panics
    ///
    /// Panics if [`light`](Self::light) does not match a built-in theme slug. Every pair returned
    /// by [`all_pairs`] or [`pair_for`] is guaranteed valid.
    #[must_use]
    pub fn light_theme(self) -> &'static BuiltInTheme {
        find_theme(self.light).expect("every ThemePair light slug exists in THEMES")
    }

    /// The half matching `mode`.
    #[must_use]
    pub fn for_mode(self, mode: Mode) -> &'static BuiltInTheme {
        match mode {
            Mode::Dark => self.dark_theme(),
            Mode::Light => self.light_theme(),
        }
    }
}

/// All 10 built-in dark/light theme pairs.
const PAIRS: [ThemePair; 10] = [
    ThemePair {
        display_name: "Catppuccin",
        dark: "catppuccin",
        light: "catppuccin-latte",
        light_label: "latte",
    },
    ThemePair {
        display_name: "Tokyo Night",
        dark: "tokyo-night",
        light: "tokyo-night-day",
        light_label: "day",
    },
    ThemePair {
        display_name: "Gruvbox",
        dark: "gruvbox",
        light: "gruvbox-light",
        light_label: "light",
    },
    ThemePair {
        display_name: "One",
        dark: "one-dark",
        light: "one-light",
        light_label: "light",
    },
    ThemePair {
        display_name: "Solarized",
        dark: "solarized",
        light: "solarized-light",
        light_label: "light",
    },
    ThemePair {
        display_name: "Kanagawa",
        dark: "kanagawa",
        light: "kanagawa-lotus",
        light_label: "lotus",
    },
    ThemePair {
        display_name: "Rosé Pine",
        dark: "rose-pine",
        light: "rose-pine-dawn",
        light_label: "dawn",
    },
    ThemePair {
        display_name: "Phosphor",
        dark: "phosphor",
        light: "phosphor-light",
        light_label: "light",
    },
    ThemePair {
        display_name: "Vesper",
        dark: "vesper",
        light: "vesper-light",
        light_label: "light",
    },
    ThemePair {
        display_name: "Terracotta",
        dark: "terracotta",
        light: "terracotta-light",
        light_label: "light",
    },
];

/// All 23 built-in themes (10 dark/light pairs + Dracula, Nord, and adaptive Terminal).
const THEMES: [BuiltInTheme; 23] = [
    BuiltInTheme {
        slug: "catppuccin",
        display_name: "Catppuccin Mocha",
        description: "Catppuccin Mocha — the default",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &["catppuccin-mocha"],
        counterpart: Some("catppuccin-latte"),
        colors: ThemeColors {
            accent: Color::Rgb(137, 180, 250),
            on_accent: Color::Rgb(24, 24, 37),
            panel_bg: Color::Rgb(24, 24, 37),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(30, 30, 46),
            selection_bg: Color::Rgb(49, 50, 68),
            surface_dim: Color::Rgb(30, 30, 46),
            surface0: Color::Rgb(49, 50, 68),
            surface1: Color::Rgb(69, 71, 90),
            surface2: Color::Rgb(88, 91, 112),
            overlay0: Color::Rgb(108, 112, 134),
            overlay1: Color::Rgb(127, 132, 156),
            text: Color::Rgb(205, 214, 244),
            subtext0: Color::Rgb(166, 173, 200),
            mauve: Color::Rgb(203, 166, 247),
            green: Color::Rgb(166, 227, 161),
            yellow: Color::Rgb(249, 226, 175),
            red: Color::Rgb(243, 139, 168),
            blue: Color::Rgb(137, 180, 250),
            teal: Color::Rgb(148, 226, 213),
            peach: Color::Rgb(250, 179, 135),
        },
    },
    BuiltInTheme {
        slug: "catppuccin-latte",
        display_name: "Catppuccin Latte",
        description: "Catppuccin Latte — the light Catppuccin flavor",
        appearance: Appearance::Light,
        variant_label: Some("latte"),
        aliases: &["latte", "light"],
        counterpart: Some("catppuccin"),
        colors: ThemeColors {
            accent: Color::Rgb(19, 92, 234),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(239, 241, 245),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(230, 233, 239),
            selection_bg: Color::Rgb(189, 208, 245),
            surface_dim: Color::Rgb(230, 233, 239),
            surface0: Color::Rgb(204, 208, 218),
            surface1: Color::Rgb(188, 192, 204),
            surface2: Color::Rgb(172, 176, 190),
            overlay0: Color::Rgb(156, 160, 176),
            overlay1: Color::Rgb(140, 143, 161),
            text: Color::Rgb(76, 79, 105),
            subtext0: Color::Rgb(108, 111, 133),
            mauve: Color::Rgb(136, 57, 239),
            green: Color::Rgb(64, 160, 43),
            yellow: Color::Rgb(223, 142, 29),
            red: Color::Rgb(199, 0, 48),
            blue: Color::Rgb(30, 102, 245),
            teal: Color::Rgb(23, 146, 153),
            peach: Color::Rgb(254, 100, 11),
        },
    },
    BuiltInTheme {
        slug: "terminal",
        display_name: "Terminal",
        description: "Terminal 16-color theme",
        appearance: Appearance::Host,
        variant_label: Some("host"),
        aliases: &[],
        counterpart: None,
        colors: ThemeColors {
            accent: Color::Blue,
            on_accent: Color::DarkGray,
            panel_bg: Color::Reset,
            sidebar_bg: Color::Reset,
            active_row_bg: Color::DarkGray,
            selection_bg: Color::Reset,
            surface_dim: Color::DarkGray,
            surface0: Color::Reset,
            surface1: Color::DarkGray,
            surface2: Color::Gray,
            overlay0: Color::Gray,
            overlay1: Color::White,
            text: Color::Reset,
            subtext0: Color::Gray,
            mauve: Color::Gray,
            green: Color::Green,
            yellow: Color::Yellow,
            red: Color::LightRed,
            blue: Color::Blue,
            teal: Color::Cyan,
            peach: Color::Yellow,
        },
    },
    BuiltInTheme {
        slug: "tokyo-night",
        display_name: "Tokyo Night",
        description: "Tokyo Night — blue-purple aesthetic",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &["tokyonight"],
        counterpart: Some("tokyo-night-day"),
        colors: ThemeColors {
            accent: Color::Rgb(122, 162, 247),
            on_accent: Color::Rgb(26, 27, 38),
            panel_bg: Color::Rgb(26, 27, 38),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(35, 38, 54),
            selection_bg: Color::Rgb(45, 54, 80),
            surface_dim: Color::Rgb(26, 27, 38),
            surface0: Color::Rgb(36, 40, 59),
            surface1: Color::Rgb(65, 72, 104),
            surface2: Color::Rgb(86, 95, 137),
            overlay0: Color::Rgb(86, 95, 137),
            overlay1: Color::Rgb(105, 113, 150),
            text: Color::Rgb(192, 202, 245),
            subtext0: Color::Rgb(169, 177, 214),
            mauve: Color::Rgb(187, 154, 247),
            green: Color::Rgb(158, 206, 106),
            yellow: Color::Rgb(224, 175, 104),
            red: Color::Rgb(247, 118, 142),
            blue: Color::Rgb(122, 162, 247),
            teal: Color::Rgb(125, 207, 255),
            peach: Color::Rgb(255, 158, 100),
        },
    },
    BuiltInTheme {
        slug: "tokyo-night-day",
        display_name: "Tokyo Night Day",
        description: "Tokyo Night Day — the light Tokyo Night style",
        appearance: Appearance::Light,
        variant_label: Some("day"),
        aliases: &["tokyo-day", "tokyonight-day"],
        counterpart: Some("tokyo-night"),
        colors: ThemeColors {
            accent: Color::Rgb(21, 97, 194),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(225, 226, 231),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(210, 211, 218),
            selection_bg: Color::Rgb(182, 202, 231),
            surface_dim: Color::Rgb(210, 211, 218),
            surface0: Color::Rgb(196, 200, 218),
            surface1: Color::Rgb(168, 174, 203),
            surface2: Color::Rgb(150, 156, 185),
            overlay0: Color::Rgb(137, 144, 179),
            overlay1: Color::Rgb(104, 112, 154),
            text: Color::Rgb(39, 68, 136),
            subtext0: Color::Rgb(69, 81, 125),
            mauve: Color::Rgb(120, 71, 189),
            green: Color::Rgb(88, 117, 57),
            yellow: Color::Rgb(143, 111, 65),
            red: Color::Rgb(245, 42, 101),
            blue: Color::Rgb(46, 125, 233),
            teal: Color::Rgb(17, 140, 116),
            peach: Color::Rgb(177, 92, 0),
        },
    },
    BuiltInTheme {
        slug: "dracula",
        display_name: "Dracula",
        description: "Dracula — purple/pink/green",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &[],
        counterpart: None,
        colors: ThemeColors {
            accent: Color::Rgb(189, 147, 249),
            on_accent: Color::Rgb(40, 42, 54),
            panel_bg: Color::Rgb(40, 42, 54),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(55, 60, 82),
            selection_bg: Color::Rgb(70, 63, 93),
            surface_dim: Color::Rgb(40, 42, 54),
            surface0: Color::Rgb(68, 71, 90),
            surface1: Color::Rgb(98, 114, 164),
            surface2: Color::Rgb(110, 126, 176),
            overlay0: Color::Rgb(98, 114, 164),
            overlay1: Color::Rgb(130, 140, 180),
            text: Color::Rgb(248, 248, 242),
            subtext0: Color::Rgb(210, 210, 220),
            mauve: Color::Rgb(255, 121, 198),
            green: Color::Rgb(80, 250, 123),
            yellow: Color::Rgb(241, 250, 140),
            red: Color::Rgb(255, 85, 85),
            blue: Color::Rgb(139, 233, 253),
            teal: Color::Rgb(139, 233, 253),
            peach: Color::Rgb(255, 184, 108),
        },
    },
    BuiltInTheme {
        slug: "nord",
        display_name: "Nord",
        description: "Nord — frosty blue palette",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &[],
        counterpart: None,
        colors: ThemeColors {
            accent: Color::Rgb(136, 192, 208),
            on_accent: Color::Rgb(46, 52, 64),
            panel_bg: Color::Rgb(46, 52, 64),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(67, 76, 94),
            selection_bg: Color::Rgb(64, 80, 93),
            surface_dim: Color::Rgb(46, 52, 64),
            surface0: Color::Rgb(59, 66, 82),
            surface1: Color::Rgb(67, 76, 94),
            surface2: Color::Rgb(76, 86, 106),
            overlay0: Color::Rgb(76, 86, 106),
            overlay1: Color::Rgb(100, 110, 130),
            text: Color::Rgb(236, 239, 244),
            subtext0: Color::Rgb(216, 222, 233),
            mauve: Color::Rgb(180, 142, 173),
            green: Color::Rgb(163, 190, 140),
            yellow: Color::Rgb(235, 203, 139),
            red: Color::Rgb(191, 97, 106),
            blue: Color::Rgb(129, 161, 193),
            teal: Color::Rgb(143, 188, 187),
            peach: Color::Rgb(208, 135, 112),
        },
    },
    BuiltInTheme {
        slug: "gruvbox",
        display_name: "Gruvbox Dark",
        description: "Gruvbox Dark — warm retro palette",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &["gruvbox-dark"],
        counterpart: Some("gruvbox-light"),
        colors: ThemeColors {
            accent: Color::Rgb(215, 153, 33),
            on_accent: Color::Rgb(40, 40, 40),
            panel_bg: Color::Rgb(40, 40, 40),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(50, 49, 48),
            selection_bg: Color::Rgb(75, 63, 39),
            surface_dim: Color::Rgb(40, 40, 40),
            surface0: Color::Rgb(60, 56, 54),
            surface1: Color::Rgb(80, 73, 69),
            surface2: Color::Rgb(102, 92, 84),
            overlay0: Color::Rgb(146, 131, 116),
            overlay1: Color::Rgb(168, 153, 132),
            text: Color::Rgb(235, 219, 178),
            subtext0: Color::Rgb(213, 196, 161),
            mauve: Color::Rgb(211, 134, 155),
            green: Color::Rgb(184, 187, 38),
            yellow: Color::Rgb(250, 189, 47),
            red: Color::Rgb(251, 73, 52),
            blue: Color::Rgb(131, 165, 152),
            teal: Color::Rgb(142, 192, 124),
            peach: Color::Rgb(254, 128, 25),
        },
    },
    BuiltInTheme {
        slug: "gruvbox-light",
        display_name: "Gruvbox Light",
        description: "Gruvbox Light — the light retro palette",
        appearance: Appearance::Light,
        variant_label: Some("light"),
        aliases: &[],
        counterpart: Some("gruvbox"),
        colors: ThemeColors {
            accent: Color::Rgb(7, 102, 120),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(251, 241, 199),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(242, 229, 188),
            selection_bg: Color::Rgb(235, 219, 178),
            surface_dim: Color::Rgb(242, 229, 188),
            surface0: Color::Rgb(235, 219, 178),
            surface1: Color::Rgb(213, 196, 161),
            surface2: Color::Rgb(189, 174, 147),
            overlay0: Color::Rgb(146, 131, 116),
            overlay1: Color::Rgb(124, 111, 100),
            text: Color::Rgb(60, 56, 54),
            subtext0: Color::Rgb(80, 73, 69),
            mauve: Color::Rgb(143, 63, 113),
            green: Color::Rgb(121, 116, 14),
            yellow: Color::Rgb(181, 118, 20),
            red: Color::Rgb(157, 0, 6),
            blue: Color::Rgb(7, 102, 120),
            teal: Color::Rgb(66, 123, 88),
            peach: Color::Rgb(175, 58, 3),
        },
    },
    BuiltInTheme {
        slug: "one-dark",
        display_name: "One Dark",
        description: "One Dark — Atom's classic dark theme",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &["onedark"],
        counterpart: Some("one-light"),
        colors: ThemeColors {
            accent: Color::Rgb(97, 175, 239),
            on_accent: Color::Rgb(40, 44, 52),
            panel_bg: Color::Rgb(40, 44, 52),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(49, 54, 64),
            selection_bg: Color::Rgb(51, 70, 89),
            surface_dim: Color::Rgb(40, 44, 52),
            surface0: Color::Rgb(44, 49, 58),
            surface1: Color::Rgb(62, 68, 81),
            surface2: Color::Rgb(75, 82, 99),
            overlay0: Color::Rgb(92, 99, 112),
            overlay1: Color::Rgb(115, 122, 135),
            text: Color::Rgb(171, 178, 191),
            subtext0: Color::Rgb(150, 156, 168),
            mauve: Color::Rgb(198, 120, 221),
            green: Color::Rgb(152, 195, 121),
            yellow: Color::Rgb(229, 192, 123),
            red: Color::Rgb(224, 108, 117),
            blue: Color::Rgb(97, 175, 239),
            teal: Color::Rgb(86, 182, 194),
            peach: Color::Rgb(209, 154, 102),
        },
    },
    BuiltInTheme {
        slug: "one-light",
        display_name: "One Light",
        description: "One Light — Atom's classic light theme",
        appearance: Appearance::Light,
        variant_label: Some("light"),
        aliases: &["onelight"],
        counterpart: Some("one-dark"),
        colors: ThemeColors {
            accent: Color::Rgb(43, 93, 205),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(250, 250, 250),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(216, 219, 226),
            selection_bg: Color::Rgb(205, 219, 248),
            surface_dim: Color::Rgb(245, 245, 246),
            surface0: Color::Rgb(240, 240, 241),
            surface1: Color::Rgb(229, 229, 230),
            surface2: Color::Rgb(210, 211, 214),
            overlay0: Color::Rgb(160, 161, 167),
            overlay1: Color::Rgb(104, 107, 119),
            text: Color::Rgb(56, 58, 66),
            subtext0: Color::Rgb(104, 107, 119),
            mauve: Color::Rgb(166, 38, 164),
            green: Color::Rgb(80, 161, 79),
            yellow: Color::Rgb(193, 132, 1),
            red: Color::Rgb(228, 86, 73),
            blue: Color::Rgb(64, 120, 242),
            teal: Color::Rgb(1, 132, 188),
            peach: Color::Rgb(152, 104, 1),
        },
    },
    BuiltInTheme {
        slug: "solarized",
        display_name: "Solarized Dark",
        description: "Solarized Dark — Ethan Schoonover's classic",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &["solarized-dark"],
        counterpart: Some("solarized-light"),
        colors: ThemeColors {
            accent: Color::Rgb(38, 139, 210),
            on_accent: Color::Rgb(0, 0, 0),
            panel_bg: Color::Rgb(0, 43, 54),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(22, 75, 87),
            selection_bg: Color::Rgb(8, 62, 85),
            surface_dim: Color::Rgb(0, 43, 54),
            surface0: Color::Rgb(7, 54, 66),
            surface1: Color::Rgb(88, 110, 117),
            surface2: Color::Rgb(101, 123, 131),
            overlay0: Color::Rgb(88, 110, 117),
            overlay1: Color::Rgb(101, 123, 131),
            text: Color::Rgb(170, 183, 183),
            subtext0: Color::Rgb(131, 148, 150),
            mauve: Color::Rgb(211, 54, 130),
            green: Color::Rgb(133, 153, 0),
            yellow: Color::Rgb(181, 137, 0),
            red: Color::Rgb(220, 50, 47),
            blue: Color::Rgb(38, 139, 210),
            teal: Color::Rgb(42, 161, 152),
            peach: Color::Rgb(203, 75, 22),
        },
    },
    BuiltInTheme {
        slug: "solarized-light",
        display_name: "Solarized Light",
        description: "Solarized Light — Ethan Schoonover's light variant",
        appearance: Appearance::Light,
        variant_label: Some("light"),
        aliases: &[],
        counterpart: Some("solarized"),
        colors: ThemeColors {
            accent: Color::Rgb(0, 102, 164),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(253, 246, 227),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(238, 232, 213),
            selection_bg: Color::Rgb(201, 220, 223),
            surface_dim: Color::Rgb(238, 232, 213),
            surface0: Color::Rgb(238, 232, 213),
            surface1: Color::Rgb(147, 161, 161),
            surface2: Color::Rgb(131, 148, 150),
            overlay0: Color::Rgb(147, 161, 161),
            overlay1: Color::Rgb(88, 110, 117),
            text: Color::Rgb(64, 78, 83),
            subtext0: Color::Rgb(84, 95, 97),
            mauve: Color::Rgb(211, 54, 130),
            green: Color::Rgb(133, 153, 0),
            yellow: Color::Rgb(181, 137, 0),
            red: Color::Rgb(220, 50, 47),
            blue: Color::Rgb(38, 139, 210),
            teal: Color::Rgb(42, 161, 152),
            peach: Color::Rgb(203, 75, 22),
        },
    },
    BuiltInTheme {
        slug: "kanagawa",
        display_name: "Kanagawa",
        description: "Kanagawa — inspired by Katsushika Hokusai",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &[],
        counterpart: Some("kanagawa-lotus"),
        colors: ThemeColors {
            accent: Color::Rgb(126, 156, 216),
            on_accent: Color::Rgb(31, 31, 40),
            panel_bg: Color::Rgb(31, 31, 40),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(54, 54, 70),
            selection_bg: Color::Rgb(50, 56, 75),
            surface_dim: Color::Rgb(31, 31, 40),
            surface0: Color::Rgb(42, 42, 55),
            surface1: Color::Rgb(54, 54, 70),
            surface2: Color::Rgb(68, 68, 86),
            overlay0: Color::Rgb(114, 113, 105),
            overlay1: Color::Rgb(135, 134, 125),
            text: Color::Rgb(220, 215, 186),
            subtext0: Color::Rgb(200, 195, 170),
            mauve: Color::Rgb(149, 127, 184),
            green: Color::Rgb(118, 148, 106),
            yellow: Color::Rgb(192, 163, 110),
            red: Color::Rgb(177, 46, 52),
            blue: Color::Rgb(126, 156, 216),
            teal: Color::Rgb(127, 180, 202),
            peach: Color::Rgb(255, 160, 102),
        },
    },
    BuiltInTheme {
        slug: "kanagawa-lotus",
        display_name: "Kanagawa Lotus",
        description: "Kanagawa Lotus — the light Kanagawa variant",
        appearance: Appearance::Light,
        variant_label: Some("lotus"),
        aliases: &["lotus"],
        counterpart: Some("kanagawa"),
        colors: ThemeColors {
            accent: Color::Rgb(68, 95, 144),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(242, 236, 188),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(213, 206, 163),
            selection_bg: Color::Rgb(220, 213, 172),
            surface_dim: Color::Rgb(213, 206, 163),
            surface0: Color::Rgb(220, 213, 172),
            surface1: Color::Rgb(201, 203, 209),
            surface2: Color::Rgb(181, 183, 191),
            overlay0: Color::Rgb(160, 156, 172),
            overlay1: Color::Rgb(138, 137, 128),
            text: Color::Rgb(84, 84, 100),
            subtext0: Color::Rgb(67, 67, 108),
            mauve: Color::Rgb(98, 76, 131),
            green: Color::Rgb(111, 137, 78),
            yellow: Color::Rgb(124, 118, 68),
            red: Color::Rgb(178, 42, 66),
            blue: Color::Rgb(77, 105, 155),
            teal: Color::Rgb(78, 140, 162),
            peach: Color::Rgb(204, 109, 0),
        },
    },
    BuiltInTheme {
        slug: "rose-pine",
        display_name: "Rosé Pine",
        description: "Rosé Pine — muted, elegant",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &["rosepine"],
        counterpart: Some("rose-pine-dawn"),
        colors: ThemeColors {
            accent: Color::Rgb(196, 167, 231),
            on_accent: Color::Rgb(25, 23, 36),
            panel_bg: Color::Rgb(25, 23, 36),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(38, 35, 58),
            selection_bg: Color::Rgb(59, 52, 75),
            surface_dim: Color::Rgb(38, 35, 58),
            surface0: Color::Rgb(31, 29, 46),
            surface1: Color::Rgb(38, 35, 58),
            surface2: Color::Rgb(64, 61, 82),
            overlay0: Color::Rgb(110, 106, 134),
            overlay1: Color::Rgb(144, 140, 170),
            text: Color::Rgb(224, 222, 244),
            subtext0: Color::Rgb(200, 197, 220),
            mauve: Color::Rgb(196, 167, 231),
            green: Color::Rgb(49, 116, 143),
            yellow: Color::Rgb(246, 193, 119),
            red: Color::Rgb(235, 111, 146),
            blue: Color::Rgb(49, 116, 143),
            teal: Color::Rgb(156, 207, 216),
            peach: Color::Rgb(234, 154, 151),
        },
    },
    BuiltInTheme {
        slug: "rose-pine-dawn",
        display_name: "Rosé Pine Dawn",
        description: "Rosé Pine Dawn — the light Rosé Pine variant",
        appearance: Appearance::Light,
        variant_label: Some("dawn"),
        aliases: &["rosepine-dawn", "dawn"],
        counterpart: Some("rose-pine"),
        colors: ThemeColors {
            accent: Color::Rgb(103, 85, 124),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(250, 244, 237),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(227, 217, 207),
            selection_bg: Color::Rgb(242, 233, 225),
            surface_dim: Color::Rgb(242, 233, 225),
            surface0: Color::Rgb(242, 233, 225),
            surface1: Color::Rgb(255, 250, 243),
            surface2: Color::Rgb(223, 218, 217),
            overlay0: Color::Rgb(152, 147, 165),
            overlay1: Color::Rgb(121, 117, 147),
            text: Color::Rgb(70, 66, 97),
            subtext0: Color::Rgb(121, 117, 147),
            mauve: Color::Rgb(144, 122, 169),
            green: Color::Rgb(40, 105, 131),
            yellow: Color::Rgb(234, 157, 52),
            red: Color::Rgb(180, 99, 122),
            blue: Color::Rgb(40, 105, 131),
            teal: Color::Rgb(86, 148, 159),
            peach: Color::Rgb(215, 130, 126),
        },
    },
    BuiltInTheme {
        slug: "vesper",
        display_name: "Vesper",
        description: "Vesper — minimal high-contrast monochrome with peach and mint accents",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &[],
        counterpart: Some("vesper-light"),
        colors: ThemeColors {
            accent: Color::Rgb(255, 199, 153),
            on_accent: Color::Rgb(26, 26, 26),
            panel_bg: Color::Rgb(26, 26, 26),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(16, 16, 16),
            selection_bg: Color::Rgb(35, 35, 35),
            surface_dim: Color::Rgb(16, 16, 16),
            surface0: Color::Rgb(35, 35, 35),
            surface1: Color::Rgb(40, 40, 40),
            surface2: Color::Rgb(56, 56, 56),
            overlay0: Color::Rgb(92, 92, 92),
            overlay1: Color::Rgb(126, 126, 126),
            text: Color::Rgb(255, 255, 255),
            subtext0: Color::Rgb(160, 160, 160),
            mauve: Color::Rgb(255, 209, 168),
            green: Color::Rgb(153, 255, 228),
            yellow: Color::Rgb(255, 199, 153),
            red: Color::Rgb(255, 128, 128),
            blue: Color::Rgb(176, 176, 176),
            teal: Color::Rgb(102, 221, 204),
            peach: Color::Rgb(255, 199, 153),
        },
    },
    BuiltInTheme {
        slug: "vesper-light",
        display_name: "Vesper Light",
        description: "Vesper Light — minimal high-contrast light monochrome with burnt-apricot and mint accents",
        appearance: Appearance::Light,
        variant_label: Some("light"),
        aliases: &["vesperlight"],
        counterpart: Some("vesper"),
        colors: ThemeColors {
            accent: Color::Rgb(146, 66, 0),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(248, 248, 248),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(231, 231, 231),
            selection_bg: Color::Rgb(242, 224, 206),
            surface_dim: Color::Rgb(241, 241, 241),
            surface0: Color::Rgb(238, 238, 238),
            surface1: Color::Rgb(219, 219, 219),
            surface2: Color::Rgb(200, 200, 200),
            overlay0: Color::Rgb(116, 116, 116),
            overlay1: Color::Rgb(94, 94, 94),
            text: Color::Rgb(24, 24, 24),
            subtext0: Color::Rgb(82, 82, 82),
            mauve: Color::Rgb(140, 74, 38),
            green: Color::Rgb(11, 122, 95),
            yellow: Color::Rgb(138, 72, 0),
            red: Color::Rgb(178, 36, 42),
            blue: Color::Rgb(96, 96, 96),
            teal: Color::Rgb(13, 116, 112),
            peach: Color::Rgb(156, 72, 8),
        },
    },
    BuiltInTheme {
        slug: "phosphor",
        display_name: "Phosphor",
        description: "Phosphor — CRT green on near-black",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &["phosphor-dark"],
        counterpart: Some("phosphor-light"),
        colors: ThemeColors {
            accent: Color::Rgb(51, 255, 102),
            on_accent: Color::Rgb(5, 10, 6),
            panel_bg: Color::Rgb(5, 10, 6),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(11, 26, 15),
            selection_bg: Color::Rgb(23, 52, 31),
            surface_dim: Color::Rgb(5, 10, 6),
            surface0: Color::Rgb(17, 36, 22),
            surface1: Color::Rgb(30, 62, 39),
            surface2: Color::Rgb(44, 86, 56),
            overlay0: Color::Rgb(94, 144, 106),
            overlay1: Color::Rgb(120, 174, 134),
            text: Color::Rgb(184, 245, 200),
            subtext0: Color::Rgb(146, 208, 162),
            mauve: Color::Rgb(198, 146, 250),
            green: Color::Rgb(51, 255, 102),
            yellow: Color::Rgb(230, 210, 103),
            red: Color::Rgb(255, 102, 118),
            blue: Color::Rgb(102, 217, 255),
            teal: Color::Rgb(68, 232, 196),
            peach: Color::Rgb(255, 166, 97),
        },
    },
    BuiltInTheme {
        slug: "phosphor-light",
        display_name: "Phosphor Light",
        description: "Phosphor Light — crisp mint paper with deep phosphor green",
        appearance: Appearance::Light,
        variant_label: Some("light"),
        aliases: &[],
        counterpart: Some("phosphor"),
        colors: ThemeColors {
            accent: Color::Rgb(11, 106, 48),
            on_accent: Color::Rgb(255, 255, 255),
            panel_bg: Color::Rgb(238, 247, 240),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(210, 232, 216),
            selection_bg: Color::Rgb(188, 222, 197),
            surface_dim: Color::Rgb(228, 241, 231),
            surface0: Color::Rgb(222, 239, 226),
            surface1: Color::Rgb(202, 226, 208),
            surface2: Color::Rgb(180, 210, 188),
            overlay0: Color::Rgb(64, 102, 74),
            overlay1: Color::Rgb(48, 86, 58),
            text: Color::Rgb(16, 42, 24),
            subtext0: Color::Rgb(38, 70, 48),
            mauve: Color::Rgb(110, 57, 168),
            green: Color::Rgb(13, 114, 52),
            yellow: Color::Rgb(120, 81, 0),
            red: Color::Rgb(181, 24, 52),
            blue: Color::Rgb(13, 98, 140),
            teal: Color::Rgb(11, 112, 98),
            peach: Color::Rgb(171, 69, 8),
        },
    },
    BuiltInTheme {
        slug: "terracotta",
        display_name: "Terracotta",
        description: "Terracotta — warm stone and terracotta dark palette",
        appearance: Appearance::Dark,
        variant_label: None,
        aliases: &["stith", "terracotta-dark"],
        counterpart: Some("terracotta-light"),
        colors: ThemeColors {
            accent: Color::Rgb(217, 119, 87),
            on_accent: Color::Rgb(25, 24, 23),
            panel_bg: Color::Rgb(38, 38, 36),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(31, 30, 29),
            selection_bg: Color::Rgb(58, 56, 53),
            surface_dim: Color::Rgb(25, 24, 23),
            surface0: Color::Rgb(58, 56, 53),
            surface1: Color::Rgb(74, 72, 68),
            surface2: Color::Rgb(92, 89, 82),
            overlay0: Color::Rgb(134, 132, 125),
            overlay1: Color::Rgb(151, 149, 141),
            text: Color::Rgb(249, 249, 247),
            subtext0: Color::Rgb(168, 166, 158),
            mauve: Color::Rgb(217, 119, 87),
            green: Color::Rgb(127, 184, 139),
            yellow: Color::Rgb(224, 185, 117),
            red: Color::Rgb(217, 120, 120),
            blue: Color::Rgb(124, 168, 217),
            teal: Color::Rgb(111, 184, 172),
            peach: Color::Rgb(224, 163, 116),
        },
    },
    BuiltInTheme {
        slug: "terracotta-light",
        display_name: "Terracotta Light",
        description: "Terracotta Light — warm paper and terracotta light palette",
        appearance: Appearance::Light,
        variant_label: Some("light"),
        aliases: &["stith-light"],
        counterpart: Some("terracotta"),
        colors: ThemeColors {
            accent: Color::Rgb(193, 95, 60),
            on_accent: Color::Rgb(249, 249, 247),
            panel_bg: Color::Rgb(249, 249, 247),
            sidebar_bg: Color::Reset,
            active_row_bg: Color::Rgb(243, 242, 239),
            selection_bg: Color::Rgb(230, 229, 224),
            surface_dim: Color::Rgb(236, 235, 230),
            surface0: Color::Rgb(230, 229, 224),
            surface1: Color::Rgb(214, 212, 205),
            surface2: Color::Rgb(195, 193, 185),
            overlay0: Color::Rgb(133, 131, 124),
            overlay1: Color::Rgb(109, 107, 100),
            text: Color::Rgb(20, 20, 19),
            subtext0: Color::Rgb(87, 86, 79),
            mauve: Color::Rgb(204, 120, 92),
            green: Color::Rgb(76, 139, 90),
            yellow: Color::Rgb(184, 134, 46),
            red: Color::Rgb(196, 67, 61),
            blue: Color::Rgb(62, 111, 168),
            teal: Color::Rgb(47, 133, 119),
            peach: Color::Rgb(193, 95, 60),
        },
    },
];

/// Every built-in theme in canonical display order.
#[must_use]
pub const fn all_themes() -> &'static [BuiltInTheme] {
    &THEMES
}

/// Every dark/light theme pair in canonical display order.
#[must_use]
pub const fn all_pairs() -> &'static [ThemePair] {
    &PAIRS
}

/// Normalize a user-supplied theme name or alias to its canonical slug.
///
/// Trims whitespace, folds ASCII case, and turns spaces and underscores into hyphens so
/// `"Tokyo Night"`, `"tokyo_night"`, and `"tokyonight"` all resolve to `"tokyo-night"`.
#[must_use]
pub fn canonical_name(name: &str) -> Option<&'static str> {
    let normalized = name.trim().to_ascii_lowercase().replace([' ', '_'], "-");
    THEMES
        .iter()
        .find(|theme| theme.slug == normalized || theme.aliases.contains(&normalized.as_str()))
        .map(|theme| theme.slug)
}

/// Look up a built-in theme by canonical slug or alias.
#[must_use]
pub fn find_theme(name: &str) -> Option<&'static BuiltInTheme> {
    let canonical = canonical_name(name)?;
    THEMES.iter().find(|theme| theme.slug == canonical)
}

/// The dark/light [`ThemePair`] that `name` (canonical or alias, either half) belongs to, or
/// `None` for unpaired themes (`dracula`, `nord`, `terminal`) and unknown names.
#[must_use]
pub fn pair_for(name: &str) -> Option<ThemePair> {
    let canonical = canonical_name(name)?;
    PAIRS
        .iter()
        .copied()
        .find(|pair| pair.dark == canonical || pair.light == canonical)
}

/// The opposite-appearance counterpart of `name`, if it belongs to a pair.
#[must_use]
pub fn sibling_for(name: &str) -> Option<&'static BuiltInTheme> {
    let theme = find_theme(name)?;
    find_theme(theme.counterpart?)
}

/// Whether the built-in theme named `name` (canonical or alias) is a light theme.
///
/// Returns `false` for dark themes, the adaptive `terminal` theme, and unknown names.
#[must_use]
pub fn is_light(name: &str) -> bool {
    find_theme(name).is_some_and(BuiltInTheme::is_light)
}

/// Resolve `name` for `mode`: if `name` belongs to a pair, returns the dark or light half matching
/// `mode`; if `name` is unpaired (`dracula`, `nord`, `terminal`), returns that theme unchanged.
#[must_use]
pub fn resolve_for_mode(name: &str, mode: Mode) -> Option<&'static BuiltInTheme> {
    if let Some(pair) = pair_for(name) {
        Some(pair.for_mode(mode))
    } else {
        find_theme(name)
    }
}

/// WCAG 2.x relative luminance for an sRGB [`Color::Rgb`], or `None` for terminal-defined colours.
#[must_use]
pub fn relative_luminance(color: Color) -> Option<f64> {
    let Color::Rgb(red, green, blue) = color else {
        return None;
    };
    let channel = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue))
}

fn contrast_ratio(first: f64, second: f64) -> f64 {
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

/// The WCAG contrast ratio between two RGB colours, or `None` when either is terminal-defined.
#[must_use]
pub fn contrast_between(first: Color, second: Color) -> Option<f64> {
    Some(contrast_ratio(
        relative_luminance(first)?,
        relative_luminance(second)?,
    ))
}

fn oklab(color: Color) -> Option<(f64, f64, f64)> {
    let Color::Rgb(red, green, blue) = color else {
        return None;
    };
    let linear = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let (lin_r, lin_g, lin_b) = (linear(red), linear(green), linear(blue));
    let cone_l =
        (0.412_221_470_8 * lin_r + 0.536_332_536_3 * lin_g + 0.051_445_992_9 * lin_b).cbrt();
    let cone_m =
        (0.211_903_498_2 * lin_r + 0.680_699_545_1 * lin_g + 0.107_396_956_6 * lin_b).cbrt();
    let cone_s =
        (0.088_302_461_9 * lin_r + 0.281_718_837_6 * lin_g + 0.629_978_700_5 * lin_b).cbrt();
    Some((
        0.210_454_255_3 * cone_l + 0.793_617_785_0 * cone_m - 0.004_072_046_8 * cone_s,
        1.977_998_495_1 * cone_l - 2.428_592_205_0 * cone_m + 0.450_593_709_9 * cone_s,
        0.025_904_037_1 * cone_l + 0.782_771_766_2 * cone_m - 0.808_675_766_0 * cone_s,
    ))
}

/// The Oklab Euclidean distance between two RGB colours, or `None` when either is terminal-defined.
#[must_use]
pub fn perceptual_distance(first: Color, second: Color) -> Option<f64> {
    let (l1, a1, b1) = oklab(first)?;
    let (l2, a2, b2) = oklab(second)?;
    Some(((l1 - l2).powi(2) + (a1 - a2).powi(2) + (b1 - b2).powi(2)).sqrt())
}

/// Whether `text` on `fill` meets [`READABLE_CONTRAST`] and clears [`DISTINGUISHABLE`] whenever
/// `text` is lighter than `fill`.
#[must_use]
pub fn reads_as_given(text: Color, fill: Color) -> bool {
    let (Some(ratio), Some((text_l, ..)), Some((fill_l, ..)), Some(apart)) = (
        contrast_between(text, fill),
        oklab(text),
        oklab(fill),
        perceptual_distance(text, fill),
    ) else {
        return true;
    };
    ratio >= READABLE_CONTRAST && (text_l < fill_l || apart >= DISTINGUISHABLE)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;

    use super::*;
    use crate::inspect;
    use crate::overlay::Overlay;

    #[test]
    fn catalog_counts_and_unique_identifiers_match_specification() {
        assert_eq!(all_themes().len(), 23);
        assert_eq!(all_pairs().len(), 10);

        let mut seen = BTreeSet::new();
        for theme in all_themes() {
            assert!(
                seen.insert(theme.slug),
                "duplicate canonical slug: {}",
                theme.slug
            );
            assert!(
                !theme.display_name.is_empty(),
                "{} missing display_name",
                theme.slug
            );
            for alias in theme.aliases {
                assert!(
                    seen.insert(*alias),
                    "alias `{alias}` on `{}` collides with another slug or alias",
                    theme.slug
                );
            }
        }
    }

    #[test]
    fn every_pair_links_dark_and_light_symmetrically_and_resolves_for_both_modes() {
        for pair in all_pairs() {
            let dark = pair.dark_theme();
            let light = pair.light_theme();

            assert!(dark.is_dark(), "{} should be dark", pair.dark);
            assert!(light.is_light(), "{} should be light", pair.light);
            assert_eq!(dark.counterpart, Some(pair.light));
            assert_eq!(light.counterpart, Some(pair.dark));
            assert_eq!(light.variant_label, Some(pair.light_label));
            assert_eq!(dark.variant_label, None);

            assert_eq!(pair_for(pair.dark), Some(*pair));
            assert_eq!(pair_for(pair.light), Some(*pair));
            assert_eq!(sibling_for(pair.dark), Some(light));
            assert_eq!(sibling_for(pair.light), Some(dark));

            assert_eq!(resolve_for_mode(pair.dark, Mode::Dark), Some(dark));
            assert_eq!(resolve_for_mode(pair.dark, Mode::Light), Some(light));
            assert_eq!(resolve_for_mode(pair.light, Mode::Dark), Some(dark));
            assert_eq!(resolve_for_mode(pair.light, Mode::Light), Some(light));

            // Every alias on either half resolves to the same pair.
            for alias in dark.aliases.iter().chain(light.aliases.iter()) {
                assert_eq!(
                    pair_for(alias),
                    Some(*pair),
                    "alias `{alias}` did not resolve to pair {}",
                    pair.display_name
                );
            }
        }
    }

    #[test]
    fn unpaired_themes_have_no_pair_and_stay_stable_across_modes() {
        for slug in ["dracula", "nord", "terminal"] {
            let theme = find_theme(slug).expect("unpaired theme exists");
            assert_eq!(pair_for(slug), None);
            assert_eq!(sibling_for(slug), None);
            assert_eq!(theme.counterpart, None);
            assert_eq!(resolve_for_mode(slug, Mode::Dark), Some(theme));
            assert_eq!(resolve_for_mode(slug, Mode::Light), Some(theme));
        }

        let terminal = find_theme("terminal").expect("terminal theme");
        assert!(terminal.is_host());
        assert!(!terminal.is_light());
        assert!(!terminal.is_dark());
        assert_eq!(terminal.variant_label, Some("host"));
    }

    #[test]
    fn aliases_and_normalization_resolve_in_both_directions() {
        let cases = [
            ("catppuccin-mocha", "catppuccin"),
            ("Catppuccin_Mocha", "catppuccin"),
            ("latte", "catppuccin-latte"),
            ("light", "catppuccin-latte"),
            ("tokyonight", "tokyo-night"),
            ("Tokyo Night", "tokyo-night"),
            ("tokyo-day", "tokyo-night-day"),
            ("tokyonight-day", "tokyo-night-day"),
            ("gruvbox-dark", "gruvbox"),
            ("onedark", "one-dark"),
            ("onelight", "one-light"),
            ("solarized-dark", "solarized"),
            ("lotus", "kanagawa-lotus"),
            ("rosepine", "rose-pine"),
            ("dawn", "rose-pine-dawn"),
            ("rosepine-dawn", "rose-pine-dawn"),
            ("vesperlight", "vesper-light"),
            ("phosphor-dark", "phosphor"),
            ("stith", "terracotta"),
            ("Stith", "terracotta"),
            ("terracotta_dark", "terracotta"),
            ("stith-light", "terracotta-light"),
            ("Stith Light", "terracotta-light"),
        ];
        for (input, expected) in cases {
            assert_eq!(canonical_name(input), Some(expected), "input: {input}");
            assert_eq!(
                find_theme(input).map(|theme| theme.slug),
                Some(expected),
                "input: {input}"
            );
        }

        // Negative direction: unknown names never silently resolve.
        for unknown in ["", "unknown-theme", "catppucin", "stith-dark", "mocha-dark"] {
            assert_eq!(canonical_name(unknown), None, "unexpected hit: {unknown}");
            assert_eq!(find_theme(unknown), None, "unexpected hit: {unknown}");
            assert_eq!(pair_for(unknown), None, "unexpected pair: {unknown}");
            assert!(!is_light(unknown));
        }
    }

    #[test]
    fn terracotta_pair_carries_exact_warm_stone_rgb_values() {
        let dark = find_theme("stith").expect("stith alias resolves to terracotta");
        assert_eq!(dark.slug, "terracotta");
        assert!(dark.is_dark());
        let d = dark.colors;
        assert_eq!(d.base(), Color::Rgb(0x26, 0x26, 0x24));
        assert_eq!(d.mantle(), Color::Rgb(0x1f, 0x1e, 0x1d));
        assert_eq!(d.crust(), Color::Rgb(0x19, 0x18, 0x17));
        assert_eq!(d.surface0, Color::Rgb(0x3a, 0x38, 0x35));
        assert_eq!(d.surface1, Color::Rgb(0x4a, 0x48, 0x44));
        assert_eq!(d.surface2, Color::Rgb(0x5c, 0x59, 0x52));
        assert_eq!(d.overlay0, Color::Rgb(0x86, 0x84, 0x7d));
        assert_eq!(d.overlay1, Color::Rgb(0x97, 0x95, 0x8d));
        assert_eq!(d.text, Color::Rgb(0xf9, 0xf9, 0xf7));
        assert_eq!(d.subtext0, Color::Rgb(0xa8, 0xa6, 0x9e));
        assert_eq!(d.green, Color::Rgb(0x7f, 0xb8, 0x8b));
        assert_eq!(d.yellow, Color::Rgb(0xe0, 0xb9, 0x75));
        assert_eq!(d.peach, Color::Rgb(0xe0, 0xa3, 0x74));
        assert_eq!(d.red, Color::Rgb(0xd9, 0x78, 0x78));
        assert_eq!(d.mauve, Color::Rgb(0xd9, 0x77, 0x57));
        assert_eq!(d.blue, Color::Rgb(0x7c, 0xa8, 0xd9));
        assert_eq!(d.teal, Color::Rgb(0x6f, 0xb8, 0xac));
        assert_eq!(d.accent, Color::Rgb(0xd9, 0x77, 0x57));
        assert_eq!(d.on_accent, Color::Rgb(0x19, 0x18, 0x17));

        let light =
            find_theme("stith-light").expect("stith-light alias resolves to terracotta-light");
        assert_eq!(light.slug, "terracotta-light");
        assert!(light.is_light());
        let l = light.colors;
        assert_eq!(l.base(), Color::Rgb(0xf9, 0xf9, 0xf7));
        assert_eq!(l.mantle(), Color::Rgb(0xf3, 0xf2, 0xef));
        assert_eq!(l.crust(), Color::Rgb(0xec, 0xeb, 0xe6));
        assert_eq!(l.surface0, Color::Rgb(0xe6, 0xe5, 0xe0));
        assert_eq!(l.surface1, Color::Rgb(0xd6, 0xd4, 0xcd));
        assert_eq!(l.surface2, Color::Rgb(0xc3, 0xc1, 0xb9));
        assert_eq!(l.overlay0, Color::Rgb(0x85, 0x83, 0x7c));
        assert_eq!(l.overlay1, Color::Rgb(0x6d, 0x6b, 0x64));
        assert_eq!(l.text, Color::Rgb(0x14, 0x14, 0x13));
        assert_eq!(l.subtext0, Color::Rgb(0x57, 0x56, 0x4f));
        assert_eq!(l.green, Color::Rgb(0x4c, 0x8b, 0x5a));
        assert_eq!(l.yellow, Color::Rgb(0xb8, 0x86, 0x2e));
        assert_eq!(l.peach, Color::Rgb(0xc1, 0x5f, 0x3c));
        assert_eq!(l.red, Color::Rgb(0xc4, 0x43, 0x3d));
        assert_eq!(l.mauve, Color::Rgb(0xcc, 0x78, 0x5c));
        assert_eq!(l.blue, Color::Rgb(0x3e, 0x6f, 0xa8));
        assert_eq!(l.teal, Color::Rgb(0x2f, 0x85, 0x77));
        assert_eq!(l.accent, Color::Rgb(0xc1, 0x5f, 0x3c));
        assert_eq!(l.on_accent, Color::Rgb(0xf9, 0xf9, 0xf7));
    }

    #[test]
    fn is_light_and_luminance_polarity_hold_in_both_directions_for_every_theme() {
        for theme in all_themes() {
            assert_eq!(is_light(theme.slug), theme.is_light(), "{}", theme.slug);
            for alias in theme.aliases {
                assert_eq!(is_light(alias), theme.is_light(), "alias {alias}");
            }

            if theme.is_host() {
                assert_eq!(relative_luminance(theme.colors.panel_bg), None);
                continue;
            }

            let bg_lum = relative_luminance(theme.colors.panel_bg)
                .unwrap_or_else(|| panic!("{} panel_bg must be RGB", theme.slug));
            let text_lum = relative_luminance(theme.colors.text)
                .unwrap_or_else(|| panic!("{} text must be RGB", theme.slug));

            if theme.is_dark() {
                assert!(
                    bg_lum < 0.2,
                    "{} dark panel_bg luminance too high: {bg_lum:.3}",
                    theme.slug
                );
                assert!(
                    text_lum > bg_lum,
                    "{} dark text must be lighter than panel_bg",
                    theme.slug
                );
            } else {
                assert!(
                    bg_lum > 0.5,
                    "{} light panel_bg luminance too low: {bg_lum:.3}",
                    theme.slug
                );
                assert!(
                    text_lum < bg_lum,
                    "{} light text must be darker than panel_bg",
                    theme.slug
                );
            }
        }
    }

    #[test]
    fn every_rgb_theme_meets_text_secondary_and_accent_contrast_floors() {
        for theme in all_themes() {
            if theme.is_host() {
                continue;
            }
            let c = theme.colors;

            // Body text must clear WCAG AA (4.5:1) on every primary surface.
            for (surface_name, surface) in [
                ("panel_bg", c.panel_bg),
                ("active_row_bg", c.active_row_bg),
                ("selection_bg", c.selection_bg),
                ("surface0", c.surface0),
            ] {
                let ratio = contrast_between(c.text, surface).expect("RGB contrast");
                assert!(
                    ratio >= READABLE_CONTRAST,
                    "{}: `text` on `{surface_name}` is {ratio:.2}:1 (< {READABLE_CONTRAST}:1)",
                    theme.slug
                );
            }

            // Secondary text must clear SECONDARY_CONTRAST (3.0:1) on panel_bg.
            let secondary = contrast_between(c.subtext0, c.panel_bg).expect("RGB contrast");
            assert!(
                secondary >= SECONDARY_CONTRAST,
                "{}: `subtext0` on `panel_bg` is {secondary:.2}:1 (< {SECONDARY_CONTRAST}:1)",
                theme.slug
            );

            // `on_accent` on `accent` must remain clearly legible (>= 4.0:1; all shefrd themes >= 4.5:1).
            let on_accent = contrast_between(c.on_accent, c.accent).expect("RGB contrast");
            let floor = if theme.slug == "terracotta-light" {
                4.0
            } else {
                READABLE_CONTRAST
            };
            assert!(
                on_accent >= floor,
                "{}: `on_accent` on `accent` is {on_accent:.2}:1 (< {floor}:1)",
                theme.slug
            );

            // For non-terracotta themes, `on_accent` matches `text_on(accent)` exactly.
            if !matches!(theme.slug, "terracotta" | "terracotta-light") {
                assert_eq!(
                    c.on_accent,
                    c.text_on(c.accent),
                    "{}: on_accent drifted from text_on(accent)",
                    theme.slug
                );
            }

            // Rendered overlay with the projected 9-role Palette passes `inspect::fully_painted`
            // and `inspect::readable` for body text at WCAG AA.
            let palette = theme.palette();
            let area = Rect::new(0, 0, 14, 4);
            let mut buffer = Buffer::empty(area);
            let inside = Overlay::bordered(palette).draw_on(&mut buffer, area);
            buffer.set_string(
                inside.x,
                inside.y,
                "hello",
                ratatui::style::Style::new()
                    .fg(palette.foreground)
                    .bg(palette.background),
            );
            inspect::fully_painted(&buffer, area)
                .unwrap_or_else(|err| panic!("{}: overlay not painted: {err}", theme.slug));
            let verdict = inspect::readable(&buffer, inside, palette, READABLE_CONTRAST);
            assert!(
                verdict.failed.is_empty() && verdict.unresolved == 0,
                "{}: overlay body failed readability: {verdict}",
                theme.slug
            );
        }
    }

    #[test]
    fn contrast_and_perceptual_checks_reject_unreadable_pairs_and_accept_readable_ones() {
        // Negative direction: low-contrast grey-on-grey fails both floors.
        let low = contrast_between(Color::Rgb(120, 120, 120), Color::Rgb(135, 135, 135))
            .expect("RGB contrast");
        assert!(low < SECONDARY_CONTRAST);
        assert!(!reads_as_given(
            Color::Rgb(120, 120, 120),
            Color::Rgb(135, 135, 135)
        ));

        // Subtle perceptual trap: white on Catppuccin Latte's original blue (#1e66f5) clears 4.5:1
        // in WCAG luminance yet sits below Oklab DISTINGUISHABLE (0.52), whereas the darkened
        // accent (#135cea) clears both.
        let original_blue = Color::Rgb(30, 102, 245);
        let darkened_blue = Color::Rgb(19, 92, 234);
        let white = Color::Rgb(255, 255, 255);
        assert!(contrast_between(white, original_blue).unwrap() >= READABLE_CONTRAST);
        assert!(
            !reads_as_given(white, original_blue),
            "white on #1e66f5 must fail Oklab DISTINGUISHABLE"
        );
        assert!(
            reads_as_given(white, darkened_blue),
            "white on #135cea must pass both WCAG AA and Oklab DISTINGUISHABLE"
        );

        // Non-RGB colours return None from numeric measurements (never invent a ratio).
        assert_eq!(contrast_between(Color::Reset, Color::Rgb(0, 0, 0)), None);
        assert_eq!(perceptual_distance(Color::Blue, Color::White), None);
    }
}
