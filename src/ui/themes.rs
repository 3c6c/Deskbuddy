//! Matte theme presets, backdrop modes, and WCAG contrast verification.

#[cfg(test)]
use eframe::egui;

use crate::engine;
use crate::ui::{color32, Palette};

/// Available color theme presets for the DeskBuddy window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeId {
    #[default]
    SignalMatte,
    WarmIvory,
    CobaltNight,
    Terminal,
    WallpaperAuto,
}

impl ThemeId {
    /// Returns the stable persistence key for this theme preset.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::SignalMatte => "signal_matte",
            Self::WarmIvory => "warm_ivory",
            Self::CobaltNight => "cobalt_night",
            Self::Terminal => "terminal",
            Self::WallpaperAuto => "wallpaper_auto",
        }
    }

    /// Parses a persistence key into a [`ThemeId`], defaulting to [`ThemeId::SignalMatte`].
    #[must_use]
    pub fn from_key(k: &str) -> Self {
        match k {
            "warm_ivory" => Self::WarmIvory,
            "cobalt_night" => Self::CobaltNight,
            "terminal" => Self::Terminal,
            "wallpaper_auto" => Self::WallpaperAuto,
            _ => Self::SignalMatte,
        }
    }

    /// Returns the human-readable label for display in settings.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::SignalMatte => "Signal Matte",
            Self::WarmIvory => "Warm Ivory",
            Self::CobaltNight => "Cobalt Night",
            Self::Terminal => "Terminal",
            Self::WallpaperAuto => "Wallpaper Auto",
        }
    }
}

/// Available window backdrop treatments rendered behind the shell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BackdropMode {
    #[default]
    Solid,
    Amoled,
    AmbientBlue,
    WallpaperBlur,
}

impl BackdropMode {
    /// Returns the stable persistence key for this backdrop mode.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Amoled => "amoled",
            Self::AmbientBlue => "ambient_blue",
            Self::WallpaperBlur => "wallpaper_blur",
        }
    }

    /// Parses a persistence key into a [`BackdropMode`], defaulting to [`BackdropMode::Solid`].
    #[must_use]
    pub fn from_key(k: &str) -> Self {
        match k {
            "amoled" => Self::Amoled,
            "ambient_blue" => Self::AmbientBlue,
            "wallpaper_blur" => Self::WallpaperBlur,
            _ => Self::Solid,
        }
    }

    /// Returns the human-readable label for display in settings.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Solid => "Matte Solid",
            Self::Amoled => "AMOLED Black",
            Self::AmbientBlue => "Ambient Blue",
            Self::WallpaperBlur => "Wallpaper Blur",
        }
    }
}

/// Resolves a [`ThemeId`] into a concrete matte [`Palette`].
#[must_use]
pub fn preset(id: ThemeId, wallpaper: Option<&engine::Colors>) -> Palette {
    match id {
        ThemeId::SignalMatte => Palette {
            light: false,
            bg: color32("#101010"),
            sidebar: color32("#151515"),
            surface: color32("#181818"),
            elevated: color32("#232323"),
            border: color32("#2A2A2A"),
            border_subtle: color32("#1F1F1F"),
            fg: color32("#EEEEEE"),
            text_secondary: color32("#B0B0B0"),
            muted: color32("#8C8C8C"),
            accent: color32("#FF783D"),
            on_accent: color32("#101010"),
            green: color32("#3FB979"),
            blue: color32("#5B9BF8"),
            yellow: color32("#E5A93B"),
            red: color32("#E5534B"),
        },
        ThemeId::WarmIvory => Palette {
            light: true,
            bg: color32("#F4F1EA"),
            sidebar: color32("#ECE8DF"),
            surface: color32("#FBF9F4"),
            elevated: color32("#E4DFD3"),
            border: color32("#D6D0C4"),
            border_subtle: color32("#E6E1D6"),
            fg: color32("#1C1A17"),
            text_secondary: color32("#4D4841"),
            muted: color32("#5E5850"),
            accent: color32("#B83E0C"),
            on_accent: color32("#FBF9F4"),
            green: color32("#1E7E4E"),
            blue: color32("#1D4ED8"),
            yellow: color32("#B26A00"),
            red: color32("#B91C1C"),
        },
        ThemeId::CobaltNight => Palette {
            light: false,
            bg: color32("#0D131F"),
            sidebar: color32("#111827"),
            surface: color32("#151E2E"),
            elevated: color32("#1E293B"),
            border: color32("#283548"),
            border_subtle: color32("#1F2A3A"),
            fg: color32("#E8EEF7"),
            text_secondary: color32("#9FB0C7"),
            // +1 RGB step over #7C90AB (4.48:1) so muted/elevated meets WCAG AA >= 4.5:1
            muted: color32("#7D91AC"),
            accent: color32("#4D9EFF"),
            on_accent: color32("#0D131F"),
            green: color32("#3FB979"),
            blue: color32("#60A5FA"),
            yellow: color32("#E5A93B"),
            red: color32("#F87171"),
        },
        ThemeId::Terminal => Palette {
            light: false,
            bg: color32("#0A0E0B"),
            sidebar: color32("#0E140F"),
            surface: color32("#121A14"),
            elevated: color32("#1A261D"),
            border: color32("#223326"),
            border_subtle: color32("#18241B"),
            fg: color32("#E2F3E5"),
            text_secondary: color32("#8EB897"),
            muted: color32("#6D9676"),
            accent: color32("#3BD16F"),
            on_accent: color32("#0A0E0B"),
            green: color32("#3BD16F"),
            blue: color32("#5EEAD4"),
            yellow: color32("#E5A93B"),
            red: color32("#F87171"),
        },
        ThemeId::WallpaperAuto => wallpaper
            .and_then(Palette::from_colors)
            .unwrap_or_else(|| preset(ThemeId::SignalMatte, None)),
    }
}

/// Computes the WCAG 2.1 contrast ratio between two `Color32` colors.
#[cfg(test)]
#[must_use]
pub fn wcag_contrast(a: egui::Color32, b: egui::Color32) -> f64 {
    let to_rgb = |c: egui::Color32| {
        (
            f64::from(c.r()) / 255.0,
            f64::from(c.g()) / 255.0,
            f64::from(c.b()) / 255.0,
        )
    };
    engine::color::contrast(to_rgb(a), to_rgb(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_fixed_presets_pass_wcag_aa_text_and_accent_contrast() {
        for id in [
            ThemeId::SignalMatte,
            ThemeId::WarmIvory,
            ThemeId::CobaltNight,
            ThemeId::Terminal,
        ] {
            let p = preset(id, None);
            assert!(wcag_contrast(p.fg, p.surface) >= 4.5, "{id:?} fg/surface");
            assert!(
                wcag_contrast(p.text_secondary, p.surface) >= 4.5,
                "{id:?} secondary/surface"
            );
            assert!(
                wcag_contrast(p.muted, p.elevated) >= 4.5,
                "{id:?} muted/elevated"
            );
            assert!(
                wcag_contrast(p.on_accent, p.accent) >= 4.5,
                "{id:?} on_accent/accent"
            );
            assert!(
                wcag_contrast(p.accent, p.surface) >= 3.0,
                "{id:?} accent/surface"
            );
        }
    }

    #[test]
    fn theme_and_backdrop_keys_roundtrip() {
        for id in [
            ThemeId::SignalMatte,
            ThemeId::WarmIvory,
            ThemeId::CobaltNight,
            ThemeId::Terminal,
            ThemeId::WallpaperAuto,
        ] {
            assert_eq!(ThemeId::from_key(id.key()), id);
            assert!(!id.label().is_empty());
        }
        assert_eq!(ThemeId::from_key("unknown"), ThemeId::SignalMatte);

        for mode in [
            BackdropMode::Solid,
            BackdropMode::Amoled,
            BackdropMode::AmbientBlue,
            BackdropMode::WallpaperBlur,
        ] {
            assert_eq!(BackdropMode::from_key(mode.key()), mode);
            assert!(!mode.label().is_empty());
        }
        assert_eq!(BackdropMode::from_key("unknown"), BackdropMode::Solid);
    }

    #[test]
    fn wallpaper_auto_falls_back_to_signal_matte_and_uses_colors_when_present() {
        assert_eq!(
            preset(ThemeId::WallpaperAuto, None),
            preset(ThemeId::SignalMatte, None)
        );
        let mut c = engine::Colors::new();
        for k in [
            "bg",
            "fg",
            "muted",
            "border",
            "surface",
            "accent",
            "on_accent",
            "green",
            "blue",
            "yellow",
            "red",
        ] {
            c.insert(
                k.to_owned(),
                if k == "bg" {
                    "#f4f1ea".to_owned()
                } else {
                    "#1c1a17".to_owned()
                },
            );
        }
        let resolved = preset(ThemeId::WallpaperAuto, Some(&c));
        assert!(resolved.light);
        assert_eq!(resolved.bg, color32("#f4f1ea"));
    }
}
