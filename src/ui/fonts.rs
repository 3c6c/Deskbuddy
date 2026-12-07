//! Bundled static font families (Plus Jakarta Sans and JetBrains Mono NL) and typography helpers.

use eframe::egui;

const SANS_400: &[u8] = include_bytes!("../../assets/fonts/PlusJakartaSans-Regular.ttf");
const SANS_500: &[u8] = include_bytes!("../../assets/fonts/PlusJakartaSans-Medium.ttf");
const SANS_600: &[u8] = include_bytes!("../../assets/fonts/PlusJakartaSans-SemiBold.ttf");
const SANS_700: &[u8] = include_bytes!("../../assets/fonts/PlusJakartaSans-Bold.ttf");

const MONO_400: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMonoNL-Regular.ttf");
const MONO_500: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMonoNL-Medium.ttf");
const MONO_600: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMonoNL-SemiBold.ttf");

/// Registers all 7 bundled static font files under named families (`sans-400..700`,
/// `mono-400..600`) and prepends `sans-400` / `mono-400` to `Proportional` / `Monospace`.
pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let prop_fallbacks = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_fallbacks = fonts
        .families
        .get(&egui::FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let sans_entries: [(&str, &[u8]); 4] = [
        ("sans-400", SANS_400),
        ("sans-500", SANS_500),
        ("sans-600", SANS_600),
        ("sans-700", SANS_700),
    ];
    let mono_entries: [(&str, &[u8]); 3] = [
        ("mono-400", MONO_400),
        ("mono-500", MONO_500),
        ("mono-600", MONO_600),
    ];

    register_family_group(&mut fonts, &sans_entries, &prop_fallbacks);
    register_family_group(&mut fonts, &mono_entries, &mono_fallbacks);

    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "sans-400".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .insert(0, "mono-400".to_owned());

    ctx.set_fonts(fonts);
}

fn register_family_group(
    fonts: &mut egui::FontDefinitions,
    entries: &[(&str, &'static [u8])],
    fallbacks: &[String],
) {
    for &(name, bytes) in entries {
        fonts
            .font_data
            .insert(name.to_owned(), egui::FontData::from_static(bytes));
        let mut chain = Vec::with_capacity(1 + fallbacks.len());
        chain.push(name.to_owned());
        chain.extend(fallbacks.iter().cloned());
        fonts
            .families
            .insert(egui::FontFamily::Name(name.into()), chain);
    }
}

/// Returns a Plus Jakarta Sans [`egui::FontId`] for the given CSS-style weight and size.
#[must_use]
pub fn sans(weight: u16, size: f32) -> egui::FontId {
    let family = match weight {
        500 => "sans-500",
        600 => "sans-600",
        700.. => "sans-700",
        _ => "sans-400",
    };
    egui::FontId::new(size, egui::FontFamily::Name(family.into()))
}

/// Returns a JetBrains Mono NL [`egui::FontId`] for the given CSS-style weight and size.
#[must_use]
pub fn mono(weight: u16, size: f32) -> egui::FontId {
    let family = match weight {
        500 => "mono-500",
        600.. => "mono-600",
        _ => "mono-400",
    };
    egui::FontId::new(size, egui::FontFamily::Name(family.into()))
}

/// Builds a tracked-out mono kicker [`egui::text::LayoutJob`] at 10.5pt medium.
#[must_use]
pub fn kicker_job(text: &str, color: egui::Color32) -> egui::text::LayoutJob {
    egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::text::TextFormat {
            font_id: mono(500, 10.5),
            color,
            extra_letter_spacing: 1.0,
            ..Default::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sans_and_mono_resolve_distinct_weight_families() {
        let s300 = sans(300, 14.0);
        let s400 = sans(400, 14.0);
        let s500 = sans(500, 14.0);
        let s600 = sans(600, 14.0);
        let s700 = sans(700, 14.0);
        let s900 = sans(900, 14.0);

        assert_eq!(s300.family, egui::FontFamily::Name("sans-400".into()));
        assert_eq!(s400.family, egui::FontFamily::Name("sans-400".into()));
        assert_eq!(s500.family, egui::FontFamily::Name("sans-500".into()));
        assert_eq!(s600.family, egui::FontFamily::Name("sans-600".into()));
        assert_eq!(s700.family, egui::FontFamily::Name("sans-700".into()));
        assert_eq!(s900.family, egui::FontFamily::Name("sans-700".into()));
        assert_eq!(s700.size, 14.0);

        let m300 = mono(300, 12.0);
        let m400 = mono(400, 12.0);
        let m500 = mono(500, 12.0);
        let m600 = mono(600, 12.0);
        let m700 = mono(700, 12.0);

        assert_eq!(m300.family, egui::FontFamily::Name("mono-400".into()));
        assert_eq!(m400.family, egui::FontFamily::Name("mono-400".into()));
        assert_eq!(m500.family, egui::FontFamily::Name("mono-500".into()));
        assert_eq!(m600.family, egui::FontFamily::Name("mono-600".into()));
        assert_eq!(m700.family, egui::FontFamily::Name("mono-600".into()));

        let job = kicker_job("TODAY", egui::Color32::WHITE);
        assert_eq!(job.text, "TODAY");
        assert_eq!(job.sections.len(), 1);
        assert_eq!(job.sections[0].format.font_id, mono(500, 10.5));
        assert_eq!(job.sections[0].format.extra_letter_spacing, 1.0);
        assert_eq!(job.sections[0].format.color, egui::Color32::WHITE);
    }

    #[test]
    fn install_registers_all_seven_fonts_without_panicking() {
        let ctx = egui::Context::default();
        install(&ctx);

        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 440.0),
            )),
            ..Default::default()
        };

        let mut heading_rect = egui::Rect::NOTHING;
        let mut kicker_rect = egui::Rect::NOTHING;
        let mut sans_narrow_width = 0.0_f32;
        let mut sans_wide_width = 0.0_f32;
        let mut mono_narrow_width = 0.0_f32;
        let mut mono_wide_width = 0.0_f32;
        let mut sans_400_h = 0.0_f32;
        let mut sans_700_h = 0.0_f32;

        let out = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                heading_rect = ui
                    .label(egui::RichText::new("Focus Session").font(sans(700, 28.0)))
                    .rect;
                kicker_rect = ui
                    .label(kicker_job("POMODORO", egui::Color32::LIGHT_GRAY))
                    .rect;

                ui.fonts(|f| {
                    let color = egui::Color32::WHITE;
                    sans_narrow_width = f
                        .layout_no_wrap("iiiiii".into(), sans(400, 16.0), color)
                        .size()
                        .x;
                    sans_wide_width = f
                        .layout_no_wrap("WWWWWW".into(), sans(400, 16.0), color)
                        .size()
                        .x;
                    mono_narrow_width = f
                        .layout_no_wrap("iiiiii".into(), mono(400, 16.0), color)
                        .size()
                        .x;
                    mono_wide_width = f
                        .layout_no_wrap("WWWWWW".into(), mono(400, 16.0), color)
                        .size()
                        .x;
                    sans_400_h = f
                        .layout_no_wrap("Focus".into(), sans(400, 16.0), color)
                        .size()
                        .y;
                    sans_700_h = f
                        .layout_no_wrap("Focus".into(), sans(700, 28.0), color)
                        .size()
                        .y;

                    // Verify every remaining registered weight lays out with positive bounds.
                    for font in [
                        sans(500, 14.0),
                        sans(600, 14.0),
                        mono(500, 14.0),
                        mono(600, 14.0),
                        egui::FontId::proportional(14.0),
                        egui::FontId::monospace(14.0),
                    ] {
                        assert!(f.layout_no_wrap("abc".into(), font, color).size().x > 0.0);
                    }
                });
            });
        });

        assert!(!out.shapes.is_empty());
        assert!(heading_rect.width() > 0.0 && heading_rect.height() > 0.0);
        assert!(kicker_rect.width() > 0.0 && kicker_rect.height() > 0.0);
        assert!(heading_rect.height() > kicker_rect.height());
        assert!(sans_700_h > sans_400_h);
        assert!(
            sans_wide_width > sans_narrow_width * 2.0,
            "proportional sans should render W much wider than i ({sans_wide_width} vs {sans_narrow_width})"
        );
        assert!(
            (mono_wide_width - mono_narrow_width).abs() < 0.01,
            "monospace font should give i and W equal advance width ({mono_wide_width} vs {mono_narrow_width})"
        );
    }
}
