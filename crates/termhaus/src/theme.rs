//! The fixed color scheme: Campbell, the default one of the Windows console.

use alacritty_terminal::{
    term::color::Colors,
    vte::ansi::{Color, NamedColor, Rgb},
};

const ANSI: [Rgb; 16] = [
    rgb(0x0c0c0c),
    rgb(0xc50f1f),
    rgb(0x13a10e),
    rgb(0xc19c00),
    rgb(0x0037da),
    rgb(0x881798),
    rgb(0x3a96dd),
    rgb(0xcccccc),
    rgb(0x767676),
    rgb(0xe74856),
    rgb(0x16c60c),
    rgb(0xf9f1a5),
    rgb(0x3b78ff),
    rgb(0xb4009e),
    rgb(0x61d6d6),
    rgb(0xf2f2f2),
];
pub const FOREGROUND: Rgb = rgb(0xcccccc);
pub const BACKGROUND: Rgb = rgb(0x0c0c0c);
const BRIGHT_FOREGROUND: Rgb = rgb(0xf2f2f2);

const fn rgb(hex: u32) -> Rgb {
    Rgb {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
    }
}

/// The color of a cell.
pub fn resolve(color: Color, redefined: &Colors) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(index) => current_color(index.into(), redefined),
        Color::Named(name) => current_color(name as usize, redefined),
    }
}

/// The color at an index of the terminal palette, taking into account the ones that programs
/// redefine. The palette holds the 256 colors of xterm followed by the ones that only have a name.
pub fn current_color(index: usize, redefined: &Colors) -> Rgb {
    redefined[index].unwrap_or_else(|| default_color(index))
}

fn default_color(index: usize) -> Rgb {
    const DIM_BLACK: usize = NamedColor::DimBlack as usize;
    const DIM_WHITE: usize = NamedColor::DimWhite as usize;
    const BACKGROUND_INDEX: usize = NamedColor::Background as usize;
    const BRIGHT_FOREGROUND_INDEX: usize = NamedColor::BrightForeground as usize;
    const DIM_FOREGROUND_INDEX: usize = NamedColor::DimForeground as usize;

    match index {
        0..=15 => ANSI[index],
        16..=231 => {
            let level = |step: usize| if step == 0 { 0 } else { 55 + 40 * step as u8 };
            let cube = index - 16;
            Rgb {
                r: level(cube / 36),
                g: level(cube / 6 % 6),
                b: level(cube % 6),
            }
        }
        232..=255 => {
            let gray = 8 + 10 * (index - 232) as u8;
            Rgb {
                r: gray,
                g: gray,
                b: gray,
            }
        }
        BACKGROUND_INDEX => BACKGROUND,
        DIM_BLACK..=DIM_WHITE => dim(ANSI[index - DIM_BLACK]),
        BRIGHT_FOREGROUND_INDEX => BRIGHT_FOREGROUND,
        DIM_FOREGROUND_INDEX => dim(FOREGROUND),
        _ => FOREGROUND,
    }
}

pub fn dim(color: Rgb) -> Rgb {
    let dim = |channel: u8| (u16::from(channel) * 2 / 3) as u8;
    Rgb {
        r: dim(color.r),
        g: dim(color.g),
        b: dim(color.b),
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::term::color::COUNT;

    use super::*;

    #[test]
    fn follows_the_xterm_palette() {
        assert_eq!(default_color(16), rgb(0x000000));
        assert_eq!(default_color(21), rgb(0x0000ff));
        assert_eq!(default_color(110), rgb(0x87afd7));
        assert_eq!(default_color(231), rgb(0xffffff));
        assert_eq!(default_color(232), rgb(0x080808));
        assert_eq!(default_color(255), rgb(0xeeeeee));
    }

    #[test]
    fn has_a_color_for_every_index() {
        for index in 0..COUNT {
            default_color(index);
        }
        assert_eq!(default_color(NamedColor::DimWhite as usize), dim(ANSI[7]));
    }

    #[test]
    fn redefined_colors_win_over_the_scheme() {
        let mut redefined = Colors::default();
        redefined[1] = Some(rgb(0x123456));

        assert_eq!(resolve(Color::Indexed(1), &redefined), rgb(0x123456));
        assert_eq!(
            resolve(Color::Named(NamedColor::Red), &redefined),
            rgb(0x123456)
        );
        assert_eq!(resolve(Color::Indexed(2), &redefined), ANSI[2]);
        assert_eq!(
            resolve(Color::Spec(rgb(0xabcdef)), &redefined),
            rgb(0xabcdef)
        );
    }
}
