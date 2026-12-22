//! Color arithmetic: contrast, and changing lightness without changing the hue.

use gtk::gdk::RGBA;
use model::Color;

/// The color as GTK draws it.
pub fn rgba(color: Color) -> RGBA {
    let channel = |shift: u32| ((color.0 >> shift) & 0xff) as f32 / 255.0;
    RGBA::new(channel(16), channel(8), channel(0), 1.0)
}

/// The same color with another opacity.
pub fn alpha(color: RGBA, alpha: f32) -> RGBA {
    RGBA::new(color.red(), color.green(), color.blue(), alpha)
}

/// `top` painted over the opaque color `below`.
pub fn over(top: RGBA, below: RGBA) -> RGBA {
    let a = top.alpha();
    let mix = |t: f32, b: f32| t * a + b * (1.0 - a);
    RGBA::new(
        mix(top.red(), below.red()),
        mix(top.green(), below.green()),
        mix(top.blue(), below.blue()),
        1.0,
    )
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// Relative luminance as WCAG defines it, 0 for black and 1 for white.
pub fn luminance(color: RGBA) -> f32 {
    0.2126 * to_linear(color.red())
        + 0.7152 * to_linear(color.green())
        + 0.0722 * to_linear(color.blue())
}

/// WCAG contrast ratio, 1 to 21.
pub fn contrast(a: RGBA, b: RGBA) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Black or white, whichever reads better on `background`.
pub fn text_on(background: RGBA) -> RGBA {
    let dark = RGBA::new(0.0, 0.0, 0.0, 0.87);
    let on_dark = contrast(over(dark, background), background);
    if contrast(RGBA::WHITE, background) >= on_dark.min(4.5) { RGBA::WHITE } else { dark }
}

/// The color itself if it stands out enough from `background`, otherwise the nearest lightness
/// of the same hue that does. 3.0 suits shapes, 4.5 suits text.
pub fn readable(color: RGBA, background: RGBA, ratio: f32) -> RGBA {
    if contrast(color, background) >= ratio {
        return color;
    }
    let [l, a, b] = to_oklab(color);
    let lighter = luminance(background) < 0.18;
    // Forty steps to black or white; less than one step is not visible.
    for step in 1..=40 {
        let t = step as f32 / 40.0;
        let l = if lighter { l + (1.0 - l) * t } else { l * (1.0 - t) };
        let candidate = from_oklab([l, a, b]);
        if contrast(candidate, background) >= ratio {
            return candidate;
        }
    }
    if lighter { RGBA::WHITE } else { RGBA::BLACK }
}

/// Where text goes on a color: the color itself if the text can be read on it, otherwise the
/// nearest lightness of the same hue on which it can. The text may be translucent, and then it
/// changes with what is behind it.
pub fn behind_text(color: RGBA, text: RGBA, ratio: f32) -> RGBA {
    let reads = |below: RGBA| contrast(over(text, below), below) >= ratio;
    if reads(color) {
        return color;
    }
    let away = away_from(text);
    let end = if luminance(away) > 0.5 { 1.0 } else { 0.0 };
    let [l, a, b] = to_oklab(color);
    let steps = (1..=40).map(|step| from_oklab([l + (end - l) * step as f32 / 40.0, a, b]));
    steps.into_iter().find(|below| reads(*below)).unwrap_or(away)
}

/// Black behind light text, white behind dark text.
pub fn away_from(text: RGBA) -> RGBA {
    if luminance(text) > 0.18 { RGBA::BLACK } else { RGBA::WHITE }
}

fn to_oklab(c: RGBA) -> [f32; 3] {
    let (r, g, b) = (to_linear(c.red()), to_linear(c.green()), to_linear(c.blue()));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Reduces the colorfulness until the color can be shown, which keeps the hue.
fn from_oklab([l, a, b]: [f32; 3]) -> RGBA {
    let mut scale = 1.0_f32;
    loop {
        let rgb = oklab_to_linear([l, a * scale, b * scale]);
        if scale <= 0.0 || rgb.iter().all(|c| (-0.001..=1.001).contains(c)) {
            return RGBA::new(from_linear(rgb[0]), from_linear(rgb[1]), from_linear(rgb[2]), 1.0);
        }
        scale -= 0.02;
    }
}

fn oklab_to_linear([l, a, b]: [f32; 3]) -> [f32; 3] {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_,
        -1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_4 * s_,
        -0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_,
    ]
}

/// Hue angle in degrees, for tests and for telling colors apart.
pub fn hue(color: RGBA) -> f32 {
    let [_, a, b] = to_oklab(color);
    b.atan2(a).to_degrees().rem_euclid(360.0)
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use super::*;

    const STATUSES: [u32; 8] =
        [0x9a9996, 0x62a0ea, 0x2ec27e, 0xc061cb, 0xe01b24, 0x5e5c64, 0xf6d32d, 0x1a5fb4];

    #[test]
    fn oklab_round_trips() {
        for hex in STATUSES {
            let color = rgba(Color(hex));
            let back = from_oklab(to_oklab(color));
            assert!((color.red() - back.red()).abs() < 0.01, "{hex:x}");
            assert!((color.blue() - back.blue()).abs() < 0.01, "{hex:x}");
        }
    }

    #[test]
    fn cap_theming__status_colors_keep_their_hue_and_stay_readable() {
        // White, libadwaita dark, black, and strongly tinted generated palettes.
        for background in [0xffffff, 0x1d1d20, 0x000000, 0x2a1512, 0xfff0d8, 0x7a7a7a, 0x123d2c] {
            let background = rgba(Color(background));
            for hex in STATUSES {
                let color = rgba(Color(hex));
                let shown = readable(color, background, 3.0);
                assert!(contrast(shown, background) >= 2.99, "{hex:x}");
                // Grays have no hue to keep, and neither does nearly black or white.
                let [l, a, b] = to_oklab(shown);
                let colorful = a.hypot(b) > 0.05 && (0.15..0.95).contains(&l);
                let [_, a, b] = to_oklab(color);
                if colorful && a.hypot(b) > 0.05 {
                    let turn = (hue(shown) - hue(color)).abs();
                    assert!(turn.min(360.0 - turn) < 6.0, "{hex:x} turned by {turn}");
                }
            }
        }
    }

    #[test]
    fn text_can_be_read_on_every_accent_color() {
        let translucent = RGBA::new(0.0, 0.0, 0.0, 0.8);
        for text in [RGBA::WHITE, RGBA::BLACK, translucent, rgba(Color(0x2a1512))] {
            for hex in STATUSES {
                let color = rgba(Color(hex));
                let below = behind_text(color, text, 4.5);
                assert!(contrast(over(text, below), below) >= 4.5, "{text} on {hex:x}");
            }
        }
        let blue = rgba(Color(0x3584e4));
        assert_ne!(behind_text(blue, RGBA::WHITE, 4.5), blue);
        assert_eq!(behind_text(blue, RGBA::BLACK, 4.5), blue);
    }

    #[test]
    fn a_readable_color_is_left_alone() {
        let green = rgba(Color(0x2ec27e));
        assert_eq!(readable(green, RGBA::BLACK, 3.0), green);
    }
}
