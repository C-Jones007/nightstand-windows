//! The Winamp skin: a late-1990s desktop player drawn in big pixels: player, equalizer and
//! playlist, with a big clock over them when the clock is full screen, and
//! the parts of the side bar, the bottom bar and Settings (`part`).
//! Everything is placed on a grid; one grid step is a whole number of screen pixels, so all
//! edges stay sharp.

use super::clockdraw::{c, Weight};
use super::skindraw::{clipped, put, txt, Ctx, EqHit, Hits, ListHit, Song};
use tiny_skia::Pixmap;

pub const GREEN: u32 = 0xFF00E800;
pub const GOLD: u32 = 0xFFD8C27A;
const DIM_GREEN: u32 = 0xFF1F5A2A;
const AMBER: u32 = 0xFFD8A000;
const RED: u32 = 0xFFC03018;
const WHITE: u32 = 0xFFFFFFFF;
/// Bars of sound (the display shows as many as fit).
pub const BARS: usize = 32;

/// What the display shows besides the song.
pub struct Look<'a> {
    pub levels: &'a [f32],
    pub peaks: &'a [f32],
    /// The sound wave (for the line picture).
    pub wave: &'a [f32],
    /// 0 bars, 1 line, 2 off.
    pub vis: u8,
    /// Show the time left instead of the time played.
    pub left: bool,
    /// Shown in place of the title for a moment (like "EQ: 1K +3.0 DB").
    pub msg: Option<&'a str>,
    pub rate: u32,
    pub t: f64,
    pub clock: Clock,
    /// The song file's own quality (0 = not known yet).
    pub kbps: u32,
    /// The listed songs' lengths in ms (0 = not known yet).
    pub lens: &'a [i64],
}

/// The full-screen clock's window, over the player.
#[derive(Default, Clone)]
pub struct Clock {
    pub big: bool,
    /// The Winamp background: a black display. Otherwise another picture is laid over it.
    pub plain: bool,
    /// The green digits are drawn here (the Amp face on the black display).
    pub drawn: bool,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
    /// "AM", "PM", or empty for a 24-hour clock.
    pub half: &'static str,
    pub weekday: String,
    pub date: String,
    /// The digits' colour.
    pub col: u32,
}

// ---- Pixels -----------------------------------------------------------------------------------

/// Draws on the grid: x, y, w and h are grid steps of p screen pixels.
pub struct Px<'a> {
    pix: &'a mut Pixmap,
    p: i32,
    /// Only draw between these columns (screen pixels).
    clip: (i32, i32),
    /// Where this drawing's own corner is (grid steps).
    o: (i32, i32),
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(24) | ch(16) | ch(8) | ch(0)
}

impl<'a> Px<'a> {
    pub fn new(pix: &'a mut Pixmap, p: i32) -> Px<'a> {
        let w = pix.width() as i32;
        Px { pix, p: p.max(1), clip: (0, w), o: (0, 0) }
    }

    fn at(pix: &'a mut Pixmap, p: i32, o: (i32, i32)) -> Px<'a> {
        Px { o, ..Px::new(pix, p) }
    }

    /// A rectangle in screen pixels, laid over what is there.
    fn raw(&mut self, x: i32, y: i32, w: i32, h: i32, col: u32) {
        let (pw, ph) = (self.pix.width() as i32, self.pix.height() as i32);
        let (x0, x1) = (x.max(self.clip.0).max(0), (x + w).min(self.clip.1).min(pw));
        let (y0, y1) = (y.max(0), (y + h).min(ph));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let a = col >> 24;
        let pre = |s: u32| (((col >> s) & 255) * a / 255) as u8;
        let src = [pre(16), pre(8), pre(0), a as u8];
        let data = self.pix.data_mut();
        for yy in y0..y1 {
            let row = &mut data[((yy * pw + x0) * 4) as usize..((yy * pw + x1) * 4) as usize];
            for d in row.chunks_exact_mut(4) {
                if a == 255 {
                    d.copy_from_slice(&src);
                } else {
                    for i in 0..4 {
                        d[i] = (src[i] as u32 + d[i] as u32 * (255 - a) / 255).min(255) as u8;
                    }
                }
            }
        }
    }

    fn r(&mut self, x: i32, y: i32, w: i32, h: i32, col: u32) {
        let p = self.p;
        self.raw((x + self.o.0) * p, (y + self.o.1) * p, w * p, h * p, col);
    }

    /// Colours from top to bottom.
    fn grad(&mut self, x: i32, y: i32, w: i32, h: i32, cols: &[u32]) {
        let p = self.p;
        let (x, y) = (x + self.o.0, y + self.o.1);
        let n = (h * p).max(1);
        for i in 0..n {
            let f = i as f32 / (n - 1).max(1) as f32 * (cols.len() - 1) as f32;
            let k = (f as usize).min(cols.len() - 2);
            self.raw(x * p, y * p + i, w * p, 1, mix(cols[k], cols[k + 1], f - k as f32));
        }
    }

    fn bevel(&mut self, (x, y, w, h): (i32, i32, i32, i32), a: u32, b: u32, hi: u32, lo: u32) {
        self.grad(x, y, w, h, &[a, b]);
        self.r(x, y, w, 1, hi);
        self.r(x, y, 1, h, hi);
        self.r(x, y + h - 1, w, 1, lo);
        self.r(x + w - 1, y, 1, h, lo);
    }

    /// A sunken display.
    fn well(&mut self, x: i32, y: i32, w: i32, h: i32, col: u32) {
        self.r(x, y, w, h, 0xFF12121C);
        self.r(x + w - 1, y, 1, h, 0xFF6C6C8C);
        self.r(x, y + h - 1, w, 1, 0xFF6C6C8C);
        self.r(x + 1, y + 1, w - 2, h - 2, col);
    }

    /// The metal panel, without a title.
    fn metal(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.grad(x, y, w, h, &[0xFF4A4A66, 0xFF38384F, 0xFF2D2D42]);
        let mut i = y + 1;
        while i < y + h - 2 {
            self.r(x + 2, i, w - 4, 1, 0x09FFFFFF);
            i += 2;
        }
        self.r(x, y, w, 1, 0xFF8D8DAB);
        self.r(x, y, 1, h, 0xFF77779A);
        self.r(x, y + h - 1, w, 1, 0xFF101018);
        self.r(x + w - 1, y, 1, h, 0xFF101018);
        self.r(x + 1, y + h - 2, w - 2, 1, 0xFF1C1C2A);
        self.r(x + w - 2, y + 1, 1, h - 2, 0xFF1C1C2A);
    }

    /// A window: the metal panel with its title between gold lines.
    pub fn window(&mut self, x: i32, y: i32, w: i32, h: i32, title: &str) {
        self.metal(x, y, w, h);
        self.r(x + 1, y + 1, w - 2, 12, 0xFF2C2C44);
        self.r(x + 1, y + 13, w - 2, 1, 0xFF15151F);
        let tw = title.len() as i32 * 5 + 8;
        let tx = x + (w - tw) / 2;
        for (a, b) in [(x + 6, tx - 2), (tx + tw + 1, x + w - 7)] {
            if b > a {
                for (dy, col) in [(4, 0xFFF0DEA0), (5, 0xFF8A763C), (8, 0xFFF0DEA0), (9, 0xFF8A763C)] {
                    self.r(a, y + dy, b - a, 1, col);
                }
            }
        }
        self.text(title, tx + 4, y + 5, WHITE);
    }

    fn text(&mut self, s: &str, x: i32, y: i32, col: u32) {
        self.text_z(s, x, y, 1, col);
    }

    /// Letters z times as big (5 x 5 steps times z), with a wider gap when they are big.
    fn text_z(&mut self, s: &str, mut x: i32, y: i32, z: i32, col: u32) {
        for ch in s.chars() {
            for (row, bits) in glyph(ch.to_ascii_uppercase()).unwrap_or([0; 5]).iter().enumerate() {
                for k in 0..5 {
                    if (bits >> (4 - k)) & 1 == 1 {
                        self.r(x + k * z, y + row as i32 * z, z, z, col);
                    }
                }
            }
            x += if z > 1 { 6 * z } else { 5 };
        }
    }

    fn text_mid(&mut self, s: &str, x: i32, w: i32, y: i32, col: u32) {
        self.text(s, x + (w - s.len() as i32 * 5 + 1) / 2, y, col);
    }

    fn digit(&mut self, n: i64, x: i32, y: i32, z: i32, col: u32) {
        for (i, s) in SEGMENTS.iter().enumerate() {
            if lit(n, i) {
                self.r(x + s[0] * z, y + s[1] * z, s[2] * z, s[3] * z, col);
            }
        }
    }

    /// Minutes and seconds, 54 x 13 steps times z.
    fn clock(&mut self, secs: i64, minus: bool, x: i32, y: i32, z: i32) {
        let (m, s) = ((secs / 60).min(99), secs % 60);
        if minus {
            self.r(x - 8 * z, y + 5 * z, 5 * z, 2 * z, GREEN);
        }
        for (n, dx) in [(m / 10, 0), (m % 10, 12), (s / 10, 30), (s % 10, 42)] {
            self.digit(n, x + dx * z, y, z, GREEN);
        }
        self.r(x + 24 * z, y + 3 * z, 2 * z, 2 * z, GREEN);
        self.r(x + 24 * z, y + 8 * z, 2 * z, 2 * z, GREEN);
    }

    /// A triangle h steps high, pointing right (d = 1) or left.
    fn tri(&mut self, x: i32, y: i32, h: i32, d: i32, col: u32) {
        let m = (h + 1) / 2;
        for i in 0..m {
            self.r(if d > 0 { x + i } else { x + m - 1 - i }, y + i, 1, h - 2 * i, col);
        }
    }

    /// A 9 x 9 sign.
    fn icon(&mut self, n: &str, x: i32, y: i32, col: u32) {
        let rows = |g: &mut Self, l: &[(i32, i32, i32, i32)]| l.iter().for_each(|b| g.r(x + b.0, y + b.1, b.2, b.3, col));
        match n {
            "play" => self.tri(x + 2, y, 9, 1, col),
            "pause" => rows(self, &[(1, 1, 2, 7), (5, 1, 2, 7)]),
            "stop" => rows(self, &[(1, 1, 7, 7)]),
            "prev" => {
                self.r(x, y + 1, 2, 7, col);
                self.tri(x + 2, y + 1, 7, -1, col);
                self.tri(x + 5, y + 1, 7, -1, col);
            }
            "next" => {
                self.tri(x - 1, y + 1, 7, 1, col);
                self.tri(x + 3, y + 1, 7, 1, col);
                self.r(x + 7, y + 1, 2, 7, col);
            }
            "heart" => rows(self, &[(1, 1, 3, 1), (5, 1, 3, 1), (0, 2, 9, 2), (1, 4, 7, 1), (2, 5, 5, 1), (3, 6, 3, 1), (4, 7, 1, 1)]),
            "list" => rows(self, &[(0, 1, 1, 1), (2, 1, 7, 1), (0, 4, 1, 1), (2, 4, 7, 1), (0, 7, 1, 1), (2, 7, 7, 1)]),
            "sound" => rows(self, &[(0, 3, 2, 3), (2, 2, 1, 5), (3, 1, 1, 7), (5, 3, 1, 3), (7, 1, 1, 7)]),
            "mute" => rows(self, &[(0, 3, 2, 3), (2, 2, 1, 5), (3, 1, 1, 7), (5, 3, 1, 1), (6, 4, 1, 1), (7, 5, 1, 1), (7, 3, 1, 1), (5, 5, 1, 1)]),
            "full" => rows(self, &[(0, 0, 3, 1), (0, 0, 1, 3), (6, 0, 3, 1), (8, 0, 1, 3), (0, 8, 3, 1), (0, 6, 1, 3), (6, 8, 3, 1), (8, 6, 1, 3)]),
            _ => {}
        }
    }

    fn key(&mut self, b: (i32, i32, i32, i32), ic: &str, on: bool, down: bool) {
        let (x, y, w, h) = b;
        if down {
            self.bevel(b, 0xFF8B8FA6, 0xFFA4A8BC, 0xFF3A3C4C, WHITE);
        } else {
            self.bevel(b, 0xFFD4D6E2, 0xFF8F93A8, WHITE, 0xFF3A3C4C);
            self.r(x + w - 2, y + 1, 1, h - 2, 0xFF7A7E94);
            self.r(x + 1, y + h - 2, w - 2, 1, 0xFF7A7E94);
        }
        self.icon(ic, x + (w - 9) / 2, y + (h - 9) / 2, if on { 0xFF0A8F2C } else { 0xFF22222E });
    }

    /// A light grey button with a word, and a small lamp when it can be on or off.
    fn toggle(&mut self, b: (i32, i32, i32, i32), t: &str, lamp: bool, on: bool) {
        let (x, y, w, h) = b;
        if on {
            self.bevel(b, 0xFF8B8FA6, 0xFFA4A8BC, 0xFF3A3C4C, WHITE);
        } else {
            self.bevel(b, 0xFFC4C6D4, 0xFF8A8EA4, WHITE, 0xFF3A3C4C);
        }
        if lamp {
            self.r(x + 4, y + h / 2 - 1, 3, 3, if on { 0xFF00F030 } else { 0xFF2A4A30 });
        }
        let lw = if lamp { 6 } else { 0 };
        self.text_mid(t, x + lw, w - lw, y + (h - 5) / 2, 0xFF1A1A24);
    }

    fn small(&mut self, b: (i32, i32, i32, i32), t: &str) {
        self.bevel(b, 0xFF77799A, 0xFF4C4E68, 0xFFA9ABC6, 0xFF181824);
        self.text_mid(t, b.0, b.2, b.1 + (b.3 - 5) / 2, WHITE);
    }

    /// A slider knob (lines across for upright sliders).
    fn thumb(&mut self, b: (i32, i32, i32, i32), upright: bool) {
        let (x, y, w, h) = b;
        self.bevel(b, 0xFFD4D6E2, 0xFF8F93A8, WHITE, 0xFF2C2E3C);
        if upright {
            self.r(x + 2, y + h / 2 - 1, w - 4, 1, 0xFF55586E);
            self.r(x + 2, y + h / 2, w - 4, 1, WHITE);
        } else {
            for d in [-2, 0, 2] {
                self.r(x + w / 2 + d, y + 2, 1, h - 4, 0xFF55586E);
            }
        }
    }

    /// The gold seek bar, v from 0 to 1.
    fn seek(&mut self, (x, y, w, h): (i32, i32, i32, i32), v: f32) {
        self.well(x, y, w, h, 0xFF1A1A28);
        self.r(x + 2, y + h / 2, w - 4, 1, 0xFF3C3C58);
        let x = x + (v * (w - SEEK_THUMB) as f32).round() as i32;
        self.bevel((x, y, SEEK_THUMB, h), 0xFFF0DEA0, 0xFFA08A48, 0xFFFFF6CC, 0xFF4A3E18);
        for d in [9, 11, 13] {
            self.r(x + d, y + 2, 1, h - 4, 0xFF6A5A28);
        }
    }

    fn moon(&mut self, x: i32, y: i32) {
        for (i, (a, w)) in [(3, 4), (2, 3), (1, 3), (1, 3), (0, 3), (0, 3), (0, 3), (1, 3), (1, 4), (2, 8), (3, 6)].iter().enumerate() {
            self.r(x + a, y + i as i32, *w, 1, GOLD);
        }
        self.r(x + 7, y + 2, 1, 3, GOLD);
        self.r(x + 6, y + 3, 3, 1, GOLD);
    }
}

/// Green (0) through yellow to red (1).
fn heat(v: f32) -> u32 {
    let v = v.clamp(0.0, 1.0);
    let hue = (120.0 - 120.0 * v) / 60.0;
    let l = (42.0 + 6.0 * v) / 100.0;
    let ch = (1.0 - (2.0 * l - 1.0).abs()) * 0.88;
    let x = ch * (1.0 - (hue % 2.0 - 1.0).abs());
    let (r, g) = if hue < 1.0 { (ch, x) } else { (x, ch) };
    let m = l - ch / 2.0;
    let q = |f: f32| ((f + m) * 255.0).round() as u32;
    0xFF00_0000 | q(r) << 16 | q(g) << 8 | q(0.0)
}

/// The seven strokes of a digit (x, y, w, h), top first, then clockwise; the middle one last.
pub const SEGMENTS: [[i32; 4]; 7] = [[1, 0, 7, 2], [7, 1, 2, 5], [7, 7, 2, 5], [1, 11, 7, 2], [0, 7, 2, 5], [0, 1, 2, 5], [1, 5, 7, 2]];

/// Is stroke i of digit n lit?
pub fn lit(n: i64, i: usize) -> bool {
    const D: [u8; 10] = [0b1111110, 0b0110000, 0b1101101, 0b1111001, 0b0110011, 0b1011011, 0b1011111, 0b1110000, 0b1111111, 0b1111011];
    (D[n.rem_euclid(10) as usize] >> (6 - i)) & 1 == 1
}

/// The pixel letters: five rows of five dots.
pub fn glyph(ch: char) -> Option<[u8; 5]> {
    let four: &[u8; 5] = match ch {
        ' ' => return Some([0; 5]),
        'M' => return Some([17, 27, 21, 17, 17]),
        'W' => return Some([17, 17, 21, 27, 17]),
        'T' => return Some([31, 4, 4, 4, 4]),
        'Y' => return Some([17, 10, 4, 4, 4]),
        'A' => b"69F99", 'B' => b"E9E9E", 'C' => b"78887", 'D' => b"E999E", 'E' => b"F8E8F", 'F' => b"F8E88", 'G' => b"78B97",
        'H' => b"99F99", 'I' => b"E444E", 'J' => b"11196", 'K' => b"9ACA9", 'L' => b"8888F", 'N' => b"9DB99", 'O' => b"69996",
        'P' => b"E9E88", 'Q' => b"699B7", 'R' => b"E9EA9", 'S' => b"7861E", 'U' => b"99996", 'V' => b"999A4", 'X' => b"99699", 'Z' => b"F168F",
        '0' => b"69996", '1' => b"26227", '2' => b"E168F", '3' => b"E161E", '4' => b"99F11", '5' => b"F8E1E", '6' => b"68E96",
        '7' => b"F1244", '8' => b"69696", '9' => b"69716",
        '.' => b"00004", ':' => b"04040", '-' => b"00E00", '(' => b"24442", ')' => b"42224", '*' => b"0A4A0", '&' => b"4A4A5",
        '\'' => b"44000", ',' => b"00048", '/' => b"12480", '+' => b"04E40", '!' => b"44404", '?' => b"61202", '%' => b"91249",
        _ => return None,
    };
    let mut out = [0; 5];
    for (o, h) in out.iter_mut().zip(four) {
        *o = ((*h as char).to_digit(16).unwrap_or(0) as u8) << 1;
    }
    Some(out)
}

/// The text in letters the pixel font has (accents dropped), or None when it needs real ones
/// (Japanese, Arabic, emoji …).
fn plain(s: &str) -> Option<String> {
    let mut out = String::new();
    for ch in s.chars().flat_map(char::to_uppercase) {
        match ch {
            'À'..='Å' | 'Ā' | 'Ă' | 'Ą' => out.push('A'),
            'Æ' => out.push_str("AE"),
            'Ç' | 'Ć' | 'Č' => out.push('C'),
            'È'..='Ë' | 'Ē' | 'Ę' | 'Ě' => out.push('E'),
            'Ì'..='Ï' | 'Ī' | 'İ' => out.push('I'),
            'Ñ' | 'Ń' | 'Ň' => out.push('N'),
            'Ò'..='Ö' | 'Ø' | 'Ō' | 'Ő' => out.push('O'),
            'Œ' => out.push_str("OE"),
            'Ù'..='Ü' | 'Ū' | 'Ů' | 'Ű' => out.push('U'),
            'Ý' | 'Ÿ' => out.push('Y'),
            'Ś' | 'Š' | 'Ş' | '$' => out.push('S'),
            'Ź' | 'Ż' | 'Ž' => out.push('Z'),
            'Ł' => out.push('L'),
            'Ğ' => out.push('G'),
            'Ř' => out.push('R'),
            '’' | '‘' | '`' | '´' | '"' | '“' | '”' => out.push('\''),
            '–' | '—' | '_' | '=' | '~' | '•' | '·' => out.push('-'),
            '[' | '{' => out.push('('),
            ']' | '}' => out.push(')'),
            '|' | '\\' => out.push('/'),
            ';' => out.push(','),
            '…' => out.push_str("..."),
            _ if glyph(ch).is_some() => out.push(ch),
            _ => return None,
        }
    }
    Some(out)
}

// ---- The Playing page ---------------------------------------------------------------------------

/// Screen pixels per grid step for a page of this size: about 2 at 100%, bigger when there is room.
fn step(w: f32, h: f32, k: f32) -> i32 {
    ((w * k / 500.0).min(h * k / 250.0) as i32).max((1.7 * k).round() as i32).max(1)
}

const BAR_COLORS: [u32; 16] = [
    0xFF188408, 0xFF299400, 0xFF319C08, 0xFF39B510, 0xFF32BE10, 0xFF29CE10, 0xFF94DE21, 0xFFBDDE29, 0xFFD6B521, 0xFFDEA518, 0xFFC67B08, 0xFFD67300, 0xFFD66600, 0xFFD65A00,
    0xFFCE2910, 0xFFEF3110,
];

/// Where the windows are, in grid steps (x, y, w, h).
struct Frame {
    p: i32,
    /// One grid step in window units.
    u: f32,
    clock: Option<Rect>,
    player: Rect,
    equalizer: Option<Rect>,
    playlist: Rect,
}

type Rect = (i32, i32, i32, i32);

fn frame(w: f32, h: f32, k: f32, big: bool) -> Frame {
    if big {
        // The clock over the amp.
        let p = ((w * k / 560.0).min(h * k / 330.0) as i32).max((1.7 * k).round() as i32).max(1);
        let u = p as f32 / k;
        let (gw, gh) = ((w / u).ceil() as i32, (h / u).ceil() as i32);
        let mh = (gh * 42 / 100).clamp(120, 170);
        let y = gh - mh;
        let three = gw >= 540;
        let w1 = if three { gw * 32 / 100 } else { gw / 2 };
        let w2 = if three { gw * 36 / 100 } else { 0 };
        return Frame {
            p,
            u,
            clock: Some((0, 0, gw, y)),
            player: (0, y, w1, mh),
            equalizer: three.then_some((w1, y, w2, mh)),
            playlist: (w1 + w2, y, gw - w1 - w2, mh),
        };
    }
    let p = step(w, h, k);
    let u = p as f32 / k;
    let (gw, gh) = ((w / u).ceil() as i32, (h / u).ceil() as i32);
    let mh = ((gh as f32 * 0.46) as i32).clamp(116, 176);
    // The equalizer needs a little more room than the player until the window is wide.
    let w1 = if gw >= 500 { gw / 2 } else { gw * 45 / 100 };
    Frame {
        p,
        u,
        clock: None,
        player: (0, 0, w1, mh),
        equalizer: Some((w1, 0, gw - w1, mh)),
        playlist: (0, mh, gw, gh - mh),
    }
}

/// The full-screen clock's display (x, y, w, h in window units): another picture or face goes there.
pub fn clock_area(w: f32, h: f32, k: f32) -> (f32, f32, f32, f32) {
    let f = frame(w, h, k, true);
    let (x, y, cw, ch) = f.clock.unwrap_or_default();
    ((x + 9) as f32 * f.u, (y + 19) as f32 * f.u, (cw - 18) as f32 * f.u, (ch - 27) as f32 * f.u)
}

pub fn amp(cx: &mut Ctx, w: f32, h: f32, s: &Song, look: &Look) -> Hits {
    let mut hits = Hits::default();
    let f = frame(w, h, cx.k, look.clock.big);
    if let Some(r) = f.clock {
        clock_panel(cx, f.p, r, &look.clock);
    }
    player_window(cx, f.p, f.u, f.player, s, look, &mut hits);
    if let Some((x, y, w, h)) = f.equalizer {
        hits.eq = Some(equalizer(cx, f.p, f.u, (x, y), w, h));
    }
    playlist(cx, f.p, f.u, f.playlist, s, look.lens, &mut hits);
    hits
}

/// The clock window: the weekday, big digits, the seconds as a row of lamps, and the date.
fn clock_panel(cx: &mut Ctx, p: i32, (x, y, w, h): Rect, c: &Clock) {
    let (base, top) = (cx.base(), cx.top());
    let mut g = Px::at(cx.pix, p, (x, y));
    let (lx, ly, lw, lh) = (8, 18, w - 16, h - 25);
    if base {
        g.window(0, 0, w, h, "CLOCK");
        g.well(lx, ly, lw, lh, 0xFF000000);
    }
    if !top || !c.drawn {
        return;
    }
    let tz = (h / 70).clamp(1, 3);
    let pad = 7 * tz;
    g.text_z(&c.weekday, lx + pad, ly + pad, tz, GOLD);
    let date_y = ly + lh - pad - 5 * tz;
    let dw = c.date.len() as i32 * if tz > 1 { 6 * tz } else { 5 };
    g.text_z(&c.date, lx + (lw - dw) / 2, date_y, tz, GOLD);
    // The seconds.
    let n = if lw - 2 * pad >= 180 { 60 } else { 30 };
    let pitch = (lw - 2 * pad) / n;
    let (sx, sy) = (lx + (lw - pitch * n + 1) / 2, date_y - 11 * tz);
    for i in 0..n {
        let lit = i * 60 / n <= c.sec as i32;
        g.r(sx + i * pitch, sy, (pitch - 1).max(1), 6 * tz, if lit { c.col } else { 0xFF182129 });
    }
    // The time, as big as fits.
    let top_y = ly + pad + 5 * tz;
    let room = sy - top_y;
    let hw = if c.half.is_empty() { 0 } else { 14 * tz };
    let z = ((lw - 2 * pad - hw) / 54).min((room - 10 * tz) / 13).max(1);
    let (dx, dy) = (lx + (lw - 54 * z - hw) / 2, top_y + (room - 13 * z + 1) / 2);
    let off = mix(0xFF000000, c.col, 0.09);
    let hide = !c.half.is_empty() && c.hour < 10;
    for (n, at) in [(c.hour / 10, 0), (c.hour % 10, 12), (c.min / 10, 30), (c.min % 10, 42)] {
        for i in 0..7 {
            let q = SEGMENTS[i];
            if !lit(n as i64, i) || (hide && at == 0) {
                g.r(dx + (at + q[0]) * z, dy + q[1] * z, q[2] * z, q[3] * z, off);
            }
        }
        if !(hide && at == 0) {
            g.digit(n as i64, dx + at * z, dy, z, c.col);
        }
    }
    g.r(dx + 24 * z, dy + 3 * z, 2 * z, 2 * z, c.col);
    g.r(dx + 24 * z, dy + 8 * z, 2 * z, 2 * z, c.col);
    if hw > 0 {
        g.text_z(c.half, dx + 54 * z + 4 * tz, dy + 13 * z - 5 * tz, tz, GOLD);
    }
}

/// The player window. Full screen it has its own seek bar and buttons (there is no bottom bar).
fn player_window(cx: &mut Ctx, p: i32, u: f32, (ox, oy, w1, mh): Rect, s: &Song, look: &Look, hits: &mut Hits) {
    let o = (ox, oy);
    let foot = if look.clock.big { 32 } else { 0 };
    let log = |x: i32, y: i32, w: i32, h: i32| ((x + ox) as f32 * u, (y + oy) as f32 * u, w as f32 * u, h as f32 * u);
    let (lx, lw) = (8, w1 - 16);
    let z = if lw >= 146 && mh - foot >= 108 { 2 } else { 1 };
    let row = 25 + 13 * z + 5;
    let title_y = row + 13;
    let (vx, vy, vw) = (lx + 5, title_y + 11, lw - 10);
    let vh = (mh - 13 - foot - vy).max(8);
    let cxs = lx + 32 + if z == 2 && lw > 160 { 4 } else { 0 };
    hits.time = Some(log(cxs - 2, 23, 55 * z, 13 * z + 4));
    hits.vis = Some(log(vx, vy, vw, vh));
    let marquee = match look.msg {
        Some(m) => m.to_string(),
        None => {
            let n = if s.index >= 0 { format!("{}. ", s.index + 1) } else { String::new() };
            let len = if s.dur_ms > 0 { format!(" ({})", super::skindraw::mmss(s.dur_ms)) } else { String::new() };
            format!("{n}{}{}{}{len}", s.artist, if s.artist.is_empty() { "" } else { " - " }, s.title)
        }
    };
    let pixel_title = plain(&marquee);
    if cx.base() {
        let mut g = Px::at(cx.pix, p, o);
        g.window(0, 0, w1, mh, "NIGHTSTAND");
        g.well(lx, 18, lw, mh - 25 - foot, 0xFF000000);
        g.r(lx + 1, row + 9, lw - 2, 1, 0xFF2A2A3C);
    }
    if cx.top() {
        let mut g = Px::at(cx.pix, p, o);
        if foot > 0 {
            let seek = (lx, mh - 36, lw, 9);
            g.seek(seek, if s.dur_ms > 0 { (s.pos_ms as f32 / s.dur_ms as f32).clamp(0.0, 1.0) } else { 0.0 });
            hits.seek = Some(log(seek.0, seek.1, seek.2, seek.3));
            let kw = ((lw - 12) / 4).min(34);
            let kx = lx + (lw - kw * 4 - 12) / 2;
            let at = |i: i32| (kx + i * (kw + 4), mh - 24, kw, 16);
            g.key(at(0), "prev", false, false);
            g.key(at(1), if s.play_when_ready { "pause" } else { "play" }, false, false);
            g.key(at(2), "next", false, false);
            g.key(at(3), "heart", s.liked, false);
            hits.keys = Some([0, 1, 2, 3].map(|i| {
                let b = at(i);
                log(b.0, b.1, b.2, b.3)
            }));
        }
        let (sign, word, col) = if s.is_playing {
            ("play", "PLAYING", GREEN)
        } else if s.play_when_ready {
            ("play", "LOADING", AMBER)
        } else if s.pos_ms > 0 {
            ("pause", "PAUSED", AMBER)
        } else {
            ("stop", "STOPPED", RED)
        };
        g.icon(sign, lx + 6, 28, col);
        let left = look.left && s.dur_ms > 0;
        g.clock(if left { s.dur_ms - s.pos_ms } else { s.pos_ms }.max(0) / 1000, left, cxs, 25, z);
        g.text(word, lx + 6, row, if s.is_playing { GREEN } else { AMBER });
        // Wide: the sound's facts in a column at the right. Narrow: beside the word.
        let khz = if look.rate > 0 { format!("{} KHZ", look.rate / 1000) } else { String::new() };
        let kbps = if look.kbps > 0 { format!("{} KBPS", look.kbps) } else { String::new() };
        let right = |t: &str| lx + lw - 6 - t.len() as i32 * 5;
        let stereo = if s.is_playing { GREEN } else { DIM_GREEN };
        if lw >= 206 {
            g.text(&kbps, right(&kbps), 25, 0xFF8A8AA8);
            g.text(&khz, right(&khz), 35, 0xFF8A8AA8);
            g.text("STEREO", right("STEREO"), 45, stereo);
        } else {
            if lw >= 125 {
                g.text_mid(&khz, lx, lw + 4, row, 0xFF8A8AA8);
            }
            g.text("STEREO", right("STEREO"), row, stereo);
        }
        // The title, moving when it is too long.
        if let Some(t) = &pixel_title {
            g.clip = ((vx + ox) * p, (vx + ox + vw) * p);
            let n = t.chars().count() as i32 * 5;
            if n > vw && look.msg.is_none() {
                let t = format!("{t}  ***  ");
                let n = t.chars().count() as i32 * 5;
                let off = (look.t * 22.0) as i32 % n;
                g.text(&t, vx - off, title_y, GREEN);
                g.text(&t, vx - off + n, title_y, GREEN);
            } else {
                g.text(t, vx, title_y, GREEN);
            }
            g.clip = (0, g.pix.width() as i32);
        }
        // The picture of the sound.
        for i in (1..vw).step_by(2) {
            for j in (1..vh).step_by(2) {
                g.r(vx + i, vy + j, 1, 1, 0xFF182129);
            }
        }
        if look.vis == 0 && !look.levels.is_empty() {
            let n = (vw + 1) / 4;
            let at = |l: &[f32], i: i32| {
                let f = i as f32 / (n - 1).max(1) as f32 * (l.len() - 1) as f32;
                let k = (f as usize).min(l.len() - 1);
                l[k] + (l[(k + 1).min(l.len() - 1)] - l[k]) * (f - k as f32)
            };
            for i in 0..n {
                let x = vx + i * 4;
                for j in 0..(at(look.levels, i).min(1.0) * vh as f32).round() as i32 {
                    g.r(x, vy + vh - 1 - j, 3, 1, BAR_COLORS[(j * 16 / vh).min(15) as usize]);
                }
                let pk = at(look.peaks, i);
                if pk > 0.02 {
                    g.r(x, vy + vh - 1 - ((pk * vh as f32).round() as i32).min(vh - 1), 3, 1, 0xFF969696);
                }
            }
        } else if look.vis == 1 {
            // Quiet songs are drawn bigger (up to 20 times), so the line always moves.
            let loudest = look.wave.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let gain = (0.45 / loudest.max(0.0225)).max(0.45);
            let mut last: Option<i32> = None;
            for i in 0..vw {
                let v = look.wave.get((i as usize * look.wave.len()) / vw.max(1) as usize).copied().unwrap_or(0.0) * gain;
                let y = (vy + vh / 2 - (v * vh as f32).round() as i32).clamp(vy, vy + vh - 1);
                let q = last.unwrap_or(y);
                g.r(vx + i, y.min(q), 1, (y - q).abs() + 1, WHITE);
                last = Some(y);
            }
        }
        if pixel_title.is_none() {
            // Letters the pixel font does not have: the normal font, in green.
            let t = txt(cx, &marquee, 8.0 * u, Weight::Normal, 0.0);
            let (x, y, w, h) = log(vx, title_y - 2, vw, 11);
            let gap = 20.0 * u;
            let off = if t.width > w { ((look.t * 22.0) as f32 * u) % (t.width + gap) } else { 0.0 };
            clipped(cx, x, y, w, h, |cx| {
                put(cx, &t, x - off, y + (h - t.height) / 2.0, c(GREEN));
                if t.width > w {
                    put(cx, &t, x - off + t.width + gap, y + (h - t.height) / 2.0, c(GREEN));
                }
            });
        }
    }
}

/// The equalizer window: ON, FLAT, the curve, PRESETS, the preamp and ten bands to drag.
fn equalizer(cx: &mut Ctx, p: i32, u: f32, o: (i32, i32), w: i32, mh: i32) -> EqHit {
    use crate::audio::eq;
    let x = 0;
    let e = eq::get();
    let on = (x + 8, 18, 28, 12);
    let flat = (x + 38, 18, 26, 12);
    let presets = (x + w - 52, 18, 44, 12);
    let (cxg, cw) = (x + 68, w - 68 - 56);
    let wide = w >= 250;
    let x0 = if wide { x + 12 } else { x + 8 };
    // The preamp, then the bands (after the dB labels when there is room for them).
    let gap = if wide { 36 } else { 0 };
    let pitch = (w - (x0 - x) * 2 - gap) as f32 / 11.0;
    let sw = (pitch as i32 - 1).clamp(8, 14);
    let stagger = pitch < 16.0;
    let sy = 38;
    let sh = mh - sy - if stagger { 21 } else { 15 };
    let col_x = |i: usize| x0 + if i > 0 { gap } else { 0 } + (pitch * i as f32 + (pitch - sw as f32) / 2.0).round() as i32;
    let f = |b: Rect| ((b.0 + o.0) as f32 * u, (b.1 + o.1) as f32 * u, b.2 as f32 * u, b.3 as f32 * u);
    let hit = EqHit {
        on: f(on),
        preset: f(presets),
        reset: f(flat),
        pre: f((x0, sy, pitch as i32, sh)),
        x0: (x0 + gap + o.0) as f32 * u + pitch * u,
        band_w: pitch * u,
        y0: ((sy + o.1) as f32 + 6.5) * u,
        h: (sh - 13) as f32 * u,
    };
    let mut g = Px::at(cx.pix, p, o);
    if cx.layer != super::skindraw::TOP {
        g.window(x, 0, w, mh, "EQUALIZER");
        g.small(flat, "FLAT");
        g.small(presets, "PRESETS");
        for i in 0..11 {
            let label = if i == 0 { "PRE" } else { eq::FREQ_LABELS[i - 1] };
            let down = if stagger && i % 2 == 1 { 6 } else { 0 };
            g.text_mid(label, col_x(i) - 8, sw + 16, sy + sh + 3 + down, GOLD);
        }
        if wide {
            let lx = x0 + pitch as i32 + 4;
            for (t, y) in [("+12 DB", sy + 4), ("+0 DB", sy + sh / 2 - 2), ("-12 DB", sy + sh - 9)] {
                g.text(t, lx, y, 0xFFC8C8DC);
            }
        }
    }
    if cx.layer != super::skindraw::BASE {
        g.toggle(on, "ON", true, e.on);
        let frac = |db: f32| ((db / eq::RANGE_DB + 1.0) / 2.0).clamp(0.0, 1.0);
        // The curve through the ten bands.
        if cw >= 24 {
            g.well(cxg, 17, cw, 19, 0xFF000000);
            for i in 1..10 {
                g.r(cxg + cw * i / 10, 18, 1, 17, 0xFF14141F);
            }
            g.r(cxg + 1, 17 + (16.0 - frac(e.preamp()) * 15.0).round() as i32, cw - 2, 1, 0xFF4A4A66);
            let b = |k: i32| frac(e.bands[k.clamp(0, 9) as usize]);
            let mut last: Option<i32> = None;
            for i in 0..cw - 4 {
                let q = i as f32 / (cw - 5).max(1) as f32 * 9.0;
                let a = (q as i32).min(8);
                let t = q - a as f32;
                let (b0, b1, b2, b3) = (b(a - 1), b(a), b(a + 1), b(a + 2));
                let v = 0.5 * (2.0 * b1 + (b2 - b0) * t + (2.0 * b0 - 5.0 * b1 + 4.0 * b2 - b3) * t * t + (3.0 * b1 - b0 - 3.0 * b2 + b3) * t * t * t);
                let v = v.clamp(0.0, 1.0);
                let y = 34 - (v * 15.0).round() as i32;
                let o = last.unwrap_or(y);
                g.r(cxg + 2 + i, y.min(o), 1, (y - o).abs() + 1, if e.on { heat(v) } else { 0xFF50506A });
                last = Some(y);
            }
        }
        for i in 0..11 {
            let v = frac(if i == 0 { e.preamp() } else { e.bands[i - 1] });
            let x = col_x(i);
            g.well(x, sy, sw, sh, 0xFF101018);
            let m = x + (sw - 4) / 2;
            g.r(m, sy + 2, 4, sh - 4, if e.on { heat(v) } else { 0xFF3A3A50 });
            g.r(m, sy + 2, 1, sh - 4, 0x59FFFFFF);
            g.r(m + 3, sy + 2, 1, sh - 4, 0x73000000);
            g.thumb((x + 1, sy + 1 + ((1.0 - v) * (sh - 13) as f32).round() as i32, sw - 2, 11), true);
        }
    }
    hit
}

/// The playlist window: the songs coming up, with a scroll bar.
fn playlist(cx: &mut Ctx, p: i32, u: f32, (ox, y, w, h): Rect, s: &Song, lens: &[i64], hits: &mut Hits) {
    let rh = 12;
    let (lx, ly, lw, lh) = (8, y + 17, w - 28, h - 24);
    if lh < rh + 4 {
        return;
    }
    let rows = ((lh - 4) / rh) as usize;
    let total = s.queue.len();
    let max = total.saturating_sub(rows);
    let first = s.scroll.min(max);
    let f = |v: i32| v as f32 * u;
    hits.list = Some(ListHit { x: f(lx + ox), y: f(ly), w: f(lw), h: f(lh), row_y: f(ly + 2), row_h: f(rh), rows, first, skip: 0 });
    let bx = w - 18;
    hits.bar = (max > 0).then(|| (f(bx + ox), f(ly + 10), f(10), f(lh - 20)));
    if !cx.base() {
        return;
    }
    {
        let mut g = Px::at(cx.pix, p, (ox, 0));
        g.window(0, y, w, h, "PLAYLIST");
        g.well(lx, ly, lw, lh, 0xFF000000);
        g.well(bx, ly, 10, lh, 0xFF1A1A28);
        let k = if max > 0 { first as f32 / max as f32 } else { 0.0 };
        g.thumb((bx + 1, ly + 1 + (k * (lh - 20) as f32).round() as i32, 8, 18), true);
        if s.scroll == 0 && total > 0 {
            g.r(lx + 2, ly + 2, lw - 4, rh, 0xFF0000C6);
        }
    }
    for (i, (artist, title)) in s.queue.iter().skip(first).take(rows).enumerate() {
        let at = first + i;
        let sep = if artist.is_empty() { "" } else { " - " };
        let col = c(if at == 0 { WHITE } else { 0xFF00FF00 });
        let top = f(ly + 2 + i as i32 * rh);
        let mut room = f(lw - 12);
        if let Some(ms) = lens.get(at).filter(|v| **v > 0) {
            let t = txt(cx, &super::skindraw::mmss(*ms), 7.6 * u, Weight::Normal, 0.0);
            put(cx, &t, f(lx + ox + lw - 6) - t.width, top + (f(rh) - t.height) / 2.0, col);
            room -= t.width + f(8);
        }
        let t = txt(cx, &format!("{}. {artist}{sep}{title}", s.queue_start + at + 1), 7.6 * u, Weight::Normal, room);
        put(cx, &t, f(lx + ox + 5), top + (f(rh) - t.height) / 2.0, col);
    }
}

// ---- Parts of the side bar and the bottom bar -----------------------------------------------------

/// One part, filling pix: "rail", "bar", "well", "nav:WORD", "key:sign", "word:WORD", "toggle:WORD",
/// "seek", "volume" (value 0..1), or "left:TEXT" / "right:TEXT" / "gold:TEXT".
pub fn part(pix: &mut Pixmap, scale: f32, name: &str, value: f32, on: bool, down: bool) {
    let p = ((2.0 * scale) as i32).max(1);
    let (w, h) = ((pix.width() as i32 + p - 1) / p, (pix.height() as i32 + p - 1) / p);
    // Whole steps only for things with an edge at the right and bottom.
    let (fw, fh) = (pix.width() as i32 / p, pix.height() as i32 / p);
    let all = (0, 0, fw, fh);
    let mut g = Px::new(pix, p);
    let (kind, arg) = name.split_once(':').unwrap_or((name, ""));
    let v = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    match kind {
        "rail" => {
            g.window(0, 0, w, h, "MENU");
            g.moon((w - 10) / 2, h - 20);
        }
        "bar" => {
            g.grad(0, 0, w, h, &[0xFF4A4A66, 0xFF2D2D42]);
            g.r(0, 0, w, 1, 0xFF8D8DAB);
            g.r(0, h - 1, w, 1, 0xFF101018);
        }
        "well" => g.well(0, 0, fw, fh, 0xFF000000),
        "nav" => {
            if on || down {
                g.bevel(all, 0xFF1A1A28, 0xFF101018, 0xFF101018, 0xFF77799A);
            } else {
                g.bevel(all, 0xFF5C5E7C, 0xFF40425A, 0xFF9A9CBA, 0xFF181824);
            }
            g.r(3, fh / 2 - 2, 4, 4, if on { 0xFF00F030 } else { 0xFF2C2C44 });
            g.text(arg, 10, (fh - 5) / 2, if on { GREEN } else { WHITE });
        }
        "key" => g.key(all, arg, on, down),
        "word" => g.toggle(all, arg, false, down),
        "toggle" => g.toggle(all, arg, true, on || down),
        "seek" => {
            g.seek(all, v);
        }
        "volume" => {
            g.well(0, fh / 2 - 3, fw, 7, 0xFF101018);
            g.r(2, fh / 2 - 1, fw - 4, 3, heat(v));
            g.thumb(((v * (fw - VOLUME_THUMB) as f32).round() as i32, fh / 2 - 5, VOLUME_THUMB, 11), false);
        }
        // Settings: a window, a section's title with gold lines after it, a flat button (its
        // words are laid over it), a card to open, and an upright slider.
        "win" => g.window(0, 0, fw, fh, arg),
        "title" => {
            let y = (fh - 5) / 2;
            g.text(arg, 0, y, GOLD);
            let x = arg.len() as i32 * 5 + 5;
            g.r(x, y + 1, fw - x, 1, 0xFF8A763C);
            g.r(x, y + 3, fw - x, 1, 0xFF8A763C);
        }
        "btn" if on || down => g.bevel(all, 0xFF1A1A28, 0xFF101018, 0xFF101018, 0xFF77799A),
        "btn" => g.bevel(all, 0xFFD4D6E2, 0xFF8F93A8, WHITE, 0xFF3A3C4C),
        "gold-btn" if down => g.bevel(all, 0xFFA08A48, 0xFFC8B26C, 0xFF4A3E18, 0xFFFFF6CC),
        "gold-btn" => g.bevel(all, 0xFFF0DEA0, 0xFFA08A48, 0xFFFFF6CC, 0xFF4A3E18),
        "card" if down => g.bevel(all, 0xFF40425A, 0xFF4C4E68, 0xFF181824, 0xFF9A9CBA),
        "card" => g.bevel(all, 0xFF5C5E7C, 0xFF40425A, 0xFF9A9CBA, 0xFF181824),
        "small" => g.small(all, arg),
        "band" => {
            g.well(0, 0, fw, fh, 0xFF101018);
            g.r((fw - 4) / 2, 2, 4, fh - 4, heat(v));
            g.r(1, fh / 2, fw - 2, 1, 0xFF6C6C8C);
            g.thumb((1, 1 + ((1.0 - v) * (fh - 13) as f32).round() as i32, fw - 2, 11), true);
        }
        "left" => g.text(arg, 0, (fh - 5) / 2, GREEN),
        "right" => g.text(arg, fw - arg.len() as i32 * 5, (fh - 5) / 2, GREEN),
        "gold" => g.text(arg, 0, (fh - 5) / 2, GOLD),
        _ => {}
    }
}

/// Knob widths in grid steps (also in ui/skins.slint: 46 px and 28 px).
const SEEK_THUMB: i32 = 23;
const VOLUME_THUMB: i32 = 14;

/// The clock's background: an empty metal window called CLOCK.
pub fn clock_window(pix: &mut Pixmap, p: i32) {
    let p = p.max(1);
    let (w, h) = ((pix.width() as i32 + p - 1) / p, (pix.height() as i32 + p - 1) / p);
    Px::new(pix, p).window(0, 0, w, h, "CLOCK");
}
