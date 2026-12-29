//! The terminal emulator: screen, scrollback, escape sequences, selection and the
//! codes of the keys. It draws nothing and follows the behaviour of PuTTY.
use crate::{
    Options, bidi,
    charset::{Charset, Decoded},
};
use std::{
    borrow::Cow,
    collections::VecDeque,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Default colours, in the order of the Colours panel. They are the ones of Windows Terminal.
pub const PALETTE: [[u8; 3]; 22] = SCHEMES[0].1;
/// Sets of colours that can be chosen together.
pub const SCHEMES: [(&str, [[u8; 3]; 22]); 8] = [
    (
        "Campbell (Windows Terminal)",
        scheme(
            [0xCCCCCC, 0xF2F2F2, 0x0C0C0C, 0xFFFFFF],
            [
                0x0C0C0C, 0xC50F1F, 0x13A10E, 0xC19C00, 0x0037DA, 0x881798, 0x3A96DD, 0xCCCCCC,
                0x767676, 0xE74856, 0x16C60C, 0xF9F1A5, 0x3B78FF, 0xB4009E, 0x61D6D6, 0xF2F2F2,
            ],
        ),
    ),
    (
        "PuTTY",
        scheme(
            [0xBBBBBB, 0xFFFFFF, 0x000000, 0x00FF00],
            [
                0x000000, 0xBB0000, 0x00BB00, 0xBBBB00, 0x0000BB, 0xBB00BB, 0x00BBBB, 0xBBBBBB,
                0x555555, 0xFF5555, 0x55FF55, 0xFFFF55, 0x5555FF, 0xFF55FF, 0x55FFFF, 0xFFFFFF,
            ],
        ),
    ),
    (
        "One Half Dark",
        scheme(
            [0xDCDFE4, 0xDCDFE4, 0x282C34, 0xFFFFFF],
            [
                0x282C34, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xDCDFE4,
                0x5A6374, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xDCDFE4,
            ],
        ),
    ),
    (
        "One Half Light",
        scheme(
            [0x383A42, 0x383A42, 0xFAFAFA, 0x4F525D],
            [
                0x383A42, 0xE45649, 0x50A14F, 0xC18301, 0x0184BC, 0xA626A4, 0x0997B3, 0xFAFAFA,
                0x4F525D, 0xDF6C75, 0x98C379, 0xE4C07A, 0x61AFEF, 0xC577DD, 0x56B5C1, 0xFFFFFF,
            ],
        ),
    ),
    (
        "Solarized Dark",
        scheme(
            [0x839496, 0xFDF6E3, 0x002B36, 0xFFFFFF],
            [
                0x002B36, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
                0x073642, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
            ],
        ),
    ),
    (
        "Solarized Light",
        scheme(
            [0x657B83, 0x073642, 0xFDF6E3, 0x002B36],
            [
                0x002B36, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
                0x073642, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
            ],
        ),
    ),
    (
        "Tango Dark",
        scheme(
            [0xD3D7CF, 0xEEEEEC, 0x000000, 0xFFFFFF],
            [
                0x000000, 0xCC0000, 0x4E9A06, 0xC4A000, 0x3465A4, 0x75507B, 0x06989A, 0xD3D7CF,
                0x555753, 0xEF2929, 0x8AE234, 0xFCE94F, 0x729FCF, 0xAD7FA8, 0x34E2E2, 0xEEEEEC,
            ],
        ),
    ),
    (
        "Vintage",
        scheme(
            [0xC0C0C0, 0xFFFFFF, 0x000000, 0xFFFFFF],
            [
                0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xC0C0C0,
                0x808080, 0xFF0000, 0x00FF00, 0xFFFF00, 0x0000FF, 0xFF00FF, 0x00FFFF, 0xFFFFFF,
            ],
        ),
    ),
];
/// Orders the text, bold text, background and cursor colours and the sixteen of ANSI.
const fn scheme(main: [u32; 4], ansi: [u32; 16]) -> [[u8; 3]; 22] {
    let first = [main[0], main[1], main[2], ansi[8], main[2], main[3]];
    let mut out = [[0; 3]; 22];
    let mut i = 0;
    while i < 22 {
        let n = if i < 6 {
            first[i]
        } else {
            ansi[(i - 6) / 2 + (i - 6) % 2 * 8]
        };
        out[i] = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        i += 1;
    }
    out
}
/// Groups of characters that a double click selects together.
pub fn default_classes() -> Vec<u8> {
    (0..=255u8)
        .map(|c| match c {
            0..=32 => 0,
            b'"' => 2,
            b'-'..=b'9' | b'A'..=b'Z' | b'_' | b'a'..=b'z' => 2,
            215 | 247 => 1,
            192.. => 2,
            _ => 1,
        })
        .collect()
}

pub const FG: u32 = 256;
pub const FG_BOLD: u32 = 257;
pub const BG: u32 = 258;
pub const BG_BOLD: u32 = 259;
pub const CURSOR_FG: u32 = 260;
pub const CURSOR_BG: u32 = 261;
/// Marks a colour given as red, green and blue instead of by number.
pub const RGB: u32 = 1 << 24;

pub const BOLD: u16 = 1;
pub const DIM: u16 = 2;
pub const UNDERLINE: u16 = 4;
pub const BLINK: u16 = 8;
pub const REVERSE: u16 = 16;
pub const STRIKE: u16 = 32;
pub const ITALIC: u16 = 64;
pub const HIDDEN: u16 = 128;
pub const OVERLINE: u16 = 256;
/// Shape of the underline: single, double, curly, dotted or dashed.
pub const LINE_SHIFT: u16 = 9;
pub const LINE_SHAPE: u16 = 7 << LINE_SHIFT;
/// The underline has the colour of the text.
pub const SAME: u32 = u32::MAX;
/// Fills the second column of a wide character.
pub const WIDE: char = '\0';

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub c: char,
    /// The rest of the characters that form one symbol with the first.
    #[allow(clippy::box_collection)]
    pub marks: Option<Box<String>>,
    pub fg: u32,
    pub bg: u32,
    /// Colour of the underline.
    pub line: u32,
    pub flags: u16,
    /// Number of the link under the text, or zero.
    pub link: u16,
}
const BLANK: Cell = Cell {
    c: ' ',
    marks: None,
    fg: FG,
    bg: BG,
    line: SAME,
    flags: 0,
    link: 0,
};
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Size {
    #[default]
    Normal,
    /// Double width.
    Wide,
    /// Halves of a line with double width and height.
    Top,
    Bottom,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub cells: Vec<Cell>,
    pub size: Size,
    /// The text continues in the next line.
    pub wrapped: bool,
    /// The last column was left empty because a wide character did not fit.
    pub short: bool,
}
impl Line {
    fn new(cols: usize, fill: &Cell) -> Self {
        Self {
            cells: vec![fill.clone(); cols],
            ..Default::default()
        }
    }
    /// Drops the empty end, to save memory in the scrollback.
    fn trim(&mut self) {
        let used = self.cells.iter().rposition(|c| *c != BLANK);
        self.cells.truncate(used.map_or(0, |n| n + 1));
        self.cells.shrink_to_fit();
    }
    fn width(&mut self, cols: usize) {
        if self.cells.get(cols).is_some_and(|c| c.c == WIDE) {
            // Only half of this character would remain
            self.cells[cols - 1].c = ' ';
            self.cells[cols - 1].marks = None;
        }
        self.cells.resize(cols, BLANK);
    }
    /// A wide character cut by the edge of the screen becomes a blank.
    fn mend(&mut self, x: usize) {
        if x == self.cells.len() {
            self.short = false;
        } else if x > 0 && self.cells[x].c == WIDE {
            for cell in &mut self.cells[x - 1..=x] {
                cell.c = ' ';
                cell.marks = None;
            }
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pos {
    pub y: i32,
    pub x: i32,
}
impl PartialOrd for Pos {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Pos {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.y, self.x).cmp(&(o.y, o.x))
    }
}

/// What the program running in the terminal asks from the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Bytes for the server.
    Send(Vec<u8>),
    Title(String),
    Icon(String),
    Resize(u16, u16),
    Bell,
    Minimise(bool),
    Maximise(bool),
    Move(i32, i32),
    Front(bool),
    Redraw,
    Print(Vec<u8>),
    PrintEnd,
    /// The echo or editing mode may have changed.
    Reset,
    /// The selection became the text to copy.
    Selected,
    /// The mouse asked to paste.
    Paste,
}
/// Facts about the window that programs can ask for.
#[derive(Clone, Debug, Default)]
pub struct WindowInfo {
    pub minimised: bool,
    pub pos: (i32, i32),
    pub pixels: (i32, i32),
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Set {
    #[default]
    Ascii,
    British,
    Line,
    Sco,
}
#[derive(Clone, Copy, Debug)]
struct Saved {
    at: Pos,
    fg: u32,
    bg: u32,
    flags: u16,
    line: u32,
    cset: usize,
    set: Set,
    utf: bool,
    wrapnext: bool,
    acs: u8,
}
/// State that the normal and the alternate screen keep apart.
#[derive(Clone, Copy, Debug)]
struct Screen {
    at: Pos,
    top: i32,
    bottom: i32,
    origin: bool,
    wrapnext: bool,
    insert: bool,
    wrap: bool,
    cset: usize,
    utf: bool,
    acs: u8,
    saved: Saved,
}
/// Stands for the two characters `?$` of a question about a mode.
const ASK_MODE: u32 = 0xe000;
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Ground,
    Escape,
    Csi,
    Osc,
    OscText,
    /// ESC was seen inside a string, so a backslash may end it.
    OscEnd,
    /// The first byte of an end mark in UTF-8 was seen.
    OscUtf,
    OscPalette,
    Vt52,
    Vt52Row,
    Vt52Column(i32),
    Vt52Colour(bool),
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum StringKind {
    Osc,
    Words,
    Other,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Selecting {
    None,
    /// The button is down but the pointer has not moved.
    Ready,
    Dragging,
    Done,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unit {
    Char,
    Word,
    Line,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    None,
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
}
/// The meaning that the settings give to a button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    None,
    Select,
    Extend,
    Paste,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Click,
    Double,
    Triple,
    Drag,
    Move,
    Release,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}
impl Mods {
    fn bitmap(self) -> u8 {
        match self.shift as u8 + self.alt as u8 * 2 + self.ctrl as u8 * 4 {
            0 => 0,
            n => n + 1,
        }
    }
}
/// The six keys between the letters and the numeric keypad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Home = 1,
    Insert,
    Delete,
    End,
    PageUp,
    PageDown,
}
/// The bytes of a key, and whether they already tell that Alt was down.
pub type Code = (Vec<u8>, bool);

pub struct Terminal {
    o: Options,
    pub cols: i32,
    pub rows: i32,
    lines: VecDeque<Line>,
    other: Vec<Line>,
    back: VecDeque<Line>,
    /// Scrollback lines that come back when the window grows.
    recent: usize,
    /// Lines of the normal screen that can be seen above the alternate one.
    hidden: usize,
    pub alternate: bool,
    s: Screen,
    s2: Screen,
    sets: [Set; 2],
    fg: u32,
    bg: u32,
    flags: u16,
    line: u32,
    default_fg: u32,
    default_bg: u32,
    erase: Cell,
    colour_erase: bool,
    tabs: Vec<bool>,
    state: State,
    query: u32,
    args: Vec<Option<u32>>,
    text: Vec<u8>,
    string: StringKind,
    charset: Charset,
    utf8: Charset,
    last: Option<char>,
    /// Where the last character is, and the cursor right after it.
    joined: Option<(Pos, Pos, bool)>,
    /// Which arguments follow a colon instead of a semicolon.
    subs: u64,
    /// Addresses of the links in the text.
    links: Vec<String>,
    link: u16,
    /// Shape and blinking of the cursor that the program chose.
    pub cursor_style: Option<(u8, bool)>,
    /// Since when the program is in the middle of drawing something.
    pub busy: Option<Instant>,
    /// The program wants to know whether the window has the focus.
    pub focus_events: bool,
    vt52: bool,
    vt52_bold: bool,
    app_cursor: bool,
    app_keypad: bool,
    nethack: bool,
    reset_132: bool,
    pub cursor_on: bool,
    pub big_cursor: bool,
    pub real_blink: bool,
    pub reverse_video: bool,
    /// Held keys do not repeat.
    pub repeat_off: bool,
    /// Characters typed by the user are also shown here.
    pub local_echo: bool,
    pub cr_newline: bool,
    pub bracketed: bool,
    mouse_mode: u8,
    mouse_sgr: bool,
    mouse_urxvt: bool,
    mouse_at: Pos,
    mouse_down: Button,
    classes: Vec<u8>,
    answer: Vec<u8>,
    title: String,
    icon: String,
    pub info: WindowInfo,
    /// Colours changed by the program, by number.
    pub colours: Vec<(u32, [u8; 3])>,
    printing: bool,
    print_only: bool,
    printed: Vec<u8>,
    bells: VecDeque<Instant>,
    last_bell: Instant,
    overloaded: bool,
    pub actions: Vec<Action>,
    /// Text for the printable log, when it is wanted.
    pub log: Option<String>,
    /// First visible line. Negative values show the scrollback.
    pub view: i32,
    output: bool,
    selecting: Selecting,
    rectangle: bool,
    unit: Unit,
    anchor: Pos,
    start: Pos,
    end: Pos,
}
/// Reads `#rrggbb` or `rgb:r/g/b`, with one to four digits for each component.
fn parse_colour(text: &str) -> Option<[u8; 3]> {
    if let Some(hex) = text
        .strip_prefix('#')
        .filter(|h| h.len() == 6 && h.is_ascii())
    {
        let n = u32::from_str_radix(hex, 16).ok()?;
        return Some([(n >> 16) as u8, (n >> 8) as u8, n as u8]);
    }
    let mut out = [0; 3];
    let mut parts = text.strip_prefix("rgb:")?.split('/');
    for to in &mut out {
        let part = parts.next().filter(|p| (1..=4).contains(&p.len()))?;
        let most = (1u32 << (4 * part.len())) - 1;
        *to = (u32::from_str_radix(part, 16).ok()? * 255 / most) as u8;
    }
    parts.next().is_none().then_some(out)
}
fn line_drawing(c: char) -> char {
    const SHAPES: [char; 32] = [
        '♦', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺', '⎻', '─',
        '⎼', '⎽', '├', '┤', '┴', '┬', '│', '≤', '≥', 'π', '≠', '£', '·', ' ',
    ];
    match c {
        '`'..='~' => SHAPES[c as usize - 0x60],
        '_' => ' ',
        _ => c,
    }
}
fn poor_line(c: char) -> char {
    match c {
        '┘' | '┐' | '┌' | '└' | '┼' | '├' | '┤' | '┴' | '┬' => '+',
        '─' | '⎺' | '⎻' | '⎼' | '⎽' => '-',
        '│' => '|',
        '♦' => '*',
        '▒' => '#',
        '°' => 'o',
        '±' => '+',
        '·' => '.',
        other => other,
    }
}
impl Terminal {
    pub fn new(o: &Options, cols: u16, rows: u16) -> Self {
        let (cols, rows) = (i32::from(cols.max(1)), i32::from(rows.max(1)));
        let saved = Saved {
            at: Pos::default(),
            fg: FG,
            bg: BG,
            flags: 0,
            line: SAME,
            cset: 0,
            set: Set::Ascii,
            utf: false,
            wrapnext: false,
            acs: 0,
        };
        let s = Screen {
            at: Pos::default(),
            top: 0,
            bottom: rows - 1,
            origin: o.origin,
            wrapnext: false,
            insert: false,
            wrap: o.wrap,
            cset: 0,
            utf: false,
            acs: 0,
            saved,
        };
        let line = Line::new(cols as usize, &BLANK);
        let mut t = Self {
            cols,
            rows,
            lines: vec![line.clone(); rows as usize].into(),
            other: vec![line; rows as usize],
            back: VecDeque::new(),
            recent: 0,
            hidden: 0,
            alternate: false,
            s,
            s2: s,
            sets: [Set::Ascii; 2],
            fg: FG,
            bg: BG,
            flags: 0,
            line: SAME,
            default_fg: FG,
            default_bg: BG,
            erase: BLANK,
            colour_erase: o.erase_colour,
            tabs: (0..cols).map(|x| x % 8 == 0).collect(),
            state: State::Ground,
            query: 0,
            args: vec![],
            text: vec![],
            string: StringKind::Osc,
            charset: Charset::new(&o.charset),
            utf8: Charset::new("UTF-8"),
            last: None,
            joined: None,
            subs: 0,
            links: vec![],
            link: 0,
            cursor_style: None,
            busy: None,
            focus_events: false,
            vt52: false,
            vt52_bold: false,
            app_cursor: o.app_cursor == 1,
            app_keypad: o.keypad == 1,
            nethack: o.keypad == 2,
            reset_132: false,
            cursor_on: true,
            big_cursor: false,
            real_blink: o.blink_text,
            reverse_video: false,
            repeat_off: false,
            local_echo: false,
            cr_newline: false,
            bracketed: false,
            mouse_mode: 0,
            mouse_sgr: false,
            mouse_urxvt: false,
            mouse_at: Pos::default(),
            mouse_down: Button::None,
            classes: o.classes.clone(),
            answer: b"\x1b[?6c".to_vec(),
            title: String::new(),
            icon: String::new(),
            info: WindowInfo::default(),
            colours: vec![],
            printing: false,
            print_only: false,
            printed: vec![],
            bells: VecDeque::new(),
            last_bell: Instant::now(),
            overloaded: false,
            actions: vec![],
            log: None,
            view: 0,
            output: false,
            selecting: Selecting::None,
            rectangle: false,
            unit: Unit::Char,
            anchor: Pos::default(),
            start: Pos::default(),
            end: Pos::default(),
            o: o.clone(),
        };
        t.classes.resize(256, 1);
        t
    }
    /// Applies settings changed during the session.
    pub fn configure(&mut self, o: &Options) {
        let old = std::mem::replace(&mut self.o, o.clone());
        if old.charset != o.charset {
            self.charset = Charset::new(&o.charset);
        }
        if old.app_cursor != o.app_cursor {
            self.app_cursor = o.app_cursor == 1;
        }
        if old.keypad != o.keypad {
            self.app_keypad = o.keypad == 1;
            self.nethack = o.keypad == 2;
        }
        if old.wrap != o.wrap {
            self.s.wrap = o.wrap;
            self.s2.wrap = o.wrap;
        }
        if old.origin != o.origin {
            self.s.origin = o.origin;
            self.s2.origin = o.origin;
        }
        if old.erase_colour != o.erase_colour {
            self.colour_erase = o.erase_colour;
            self.set_erase();
        }
        if old.blink_text != o.blink_text {
            self.real_blink = o.blink_text;
        }
        if old.classes != o.classes {
            self.classes = o.classes.clone();
            self.classes.resize(256, 1);
        }
        if o.no_mouse {
            self.mouse_mode = 0;
        }
        if o.no_alt_screen {
            self.swap(false, false, false);
        }
        while self.back.len() > o.scrollback as usize {
            self.back.pop_front();
        }
        self.recent = self.recent.min(self.back.len());
        self.scroll_view(0);
    }
    pub fn options(&self) -> &Options {
        &self.o
    }

    // ---------------------------------------------------------------- lines
    /// Lines above the screen.
    pub fn above(&self) -> i32 {
        let hidden = if self.alternate && self.o.erase_scroll {
            self.hidden
        } else {
            0
        };
        (self.back.len() + hidden) as i32
    }
    /// A line of the screen, or of the scrollback when `y` is negative.
    pub fn line(&self, y: i32) -> Cow<'_, Line> {
        if y >= 0 {
            return Cow::Borrowed(&self.lines[y.min(self.rows - 1) as usize]);
        }
        let at = (self.above() + y).max(0) as usize;
        let line = match self.back.get(at) {
            Some(line) => line,
            None => &self.other[(at - self.back.len()).min(self.other.len() - 1)],
        };
        if line.cells.len() == self.cols as usize {
            return Cow::Borrowed(line);
        }
        let mut line = line.clone();
        line.width(self.cols as usize);
        Cow::Owned(line)
    }
    pub fn cursor(&self) -> (Pos, bool) {
        (self.s.at, self.s.wrapnext)
    }
    fn row(&mut self) -> &mut Line {
        let y = self.s.at.y as usize;
        &mut self.lines[y]
    }
    fn scroll(&mut self, top: i32, bottom: i32, lines: i32, save: bool) {
        let save = save && top == 0 && !self.alternate;
        let height = bottom - top + 1;
        let blank = Line::new(self.cols as usize, &self.erase.clone());
        if lines < 0 {
            for _ in 0..(-lines).min(height) {
                self.lines.remove(bottom as usize);
                self.lines.insert(top as usize, blank.clone());
                for (is_end, p) in [(false, self.start), (true, self.end)] {
                    if (top..=bottom).contains(&p.y) {
                        let mut p = Pos { y: p.y + 1, ..p };
                        if p.y > bottom {
                            p = Pos {
                                y: bottom + 1,
                                x: 0,
                            };
                        }
                        *(if is_end {
                            &mut self.end
                        } else {
                            &mut self.start
                        }) = p;
                    }
                }
            }
            return;
        }
        for _ in 0..lines.min(height) {
            let mut line = self.lines.remove(top as usize).unwrap();
            let mut limit = top;
            if save && self.o.scrollback > 0 {
                if self.back.len() >= self.o.scrollback as usize {
                    self.back.pop_front();
                } else {
                    self.recent += 1;
                }
                line.trim();
                self.back.push_back(line);
                // Someone reading the scrollback keeps seeing the same text
                if self.view < 0 {
                    self.view = (self.view - 1).max(-self.above());
                }
                limit = -self.above();
            } else if save {
                limit = 0;
            }
            self.lines.insert(bottom as usize, blank.clone());
            if self.selecting != Selecting::None {
                let shift = |p: Pos| {
                    if !(limit..=bottom).contains(&p.y) && !(save && p.y <= bottom) {
                        return p;
                    }
                    if p.y - 1 < limit {
                        return Pos { y: limit, x: 0 };
                    }
                    Pos { y: p.y - 1, ..p }
                };
                (self.start, self.end, self.anchor) =
                    (shift(self.start), shift(self.end), shift(self.anchor));
                if self.start == self.end {
                    self.deselect();
                }
            }
        }
    }
    fn newline(&mut self) {
        if self.s.at.y == self.s.bottom {
            self.scroll(self.s.top, self.s.bottom, 1, true);
        } else if self.s.at.y < self.rows - 1 {
            self.s.at.y += 1;
        }
    }
    fn go(&mut self, x: i32, y: i32, limits: u8) {
        let x = x.clamp(0, self.cols - 1);
        let mut y = y;
        if limits > 0 {
            let from = self.s.at.y;
            if (from >= self.s.top || limits == 2) && y < self.s.top {
                y = self.s.top;
            }
            if (from <= self.s.bottom || limits == 2) && y > self.s.bottom {
                y = self.s.bottom;
            }
        }
        self.s.at = Pos {
            x,
            y: y.clamp(0, self.rows - 1),
        };
        self.s.wrapnext = false;
        self.output = true;
    }
    fn set_erase(&mut self) {
        self.erase = BLANK;
        if self.colour_erase {
            self.erase.fg = self.fg;
            self.erase.bg = self.bg;
        }
    }
    /// Clears a part of the line or of the screen, relative to the cursor.
    fn clear(&mut self, line_only: bool, before: bool, after: bool) {
        let at = self.s.at;
        let (mut from, mut to) = if line_only {
            (Pos { y: at.y, x: 0 }, Pos { y: at.y + 1, x: 0 })
        } else {
            (Pos::default(), Pos { y: self.rows, x: 0 })
        };
        let mut edge = at.x;
        if !before {
            edge += self.s.wrapnext as i32;
            from = Pos { y: at.y, x: edge };
        }
        if !after {
            edge += 1;
            to = Pos { y: at.y, x: edge };
        }
        if !before || !after {
            self.row().mend(edge as usize);
        }
        self.touch(from, to);
        let whole_lines = !line_only && from == Pos::default() && to.x == 0;
        if whole_lines && self.o.erase_scroll {
            let mut count = to.y;
            if count == self.rows {
                count = self.used(&self.lines);
            }
            if count > 0 {
                self.scroll(0, count - 1, count, true);
            }
            // The kept lines must not come back when the window grows
            if !self.alternate {
                self.recent = 0;
            }
        } else {
            let fill = self.erase.clone();
            for y in from.y..=to.y.min(self.rows - 1) {
                let first = if y == from.y { from.x as usize } else { 0 };
                let last = if y == to.y {
                    to.x as usize
                } else {
                    self.cols as usize
                };
                let line = &mut self.lines[y as usize];
                if first < last {
                    line.cells[first..last].fill(fill.clone());
                }
                if y < to.y {
                    (line.wrapped, line.short) = (false, false);
                    if !line_only {
                        line.size = Size::Normal;
                    }
                }
            }
        }
        self.output = true;
    }
    /// Number of lines up to the last one with text.
    fn used<'a, T>(&self, lines: &'a T) -> i32
    where
        &'a T: IntoIterator<Item = &'a Line, IntoIter: DoubleEndedIterator + ExactSizeIterator>,
    {
        lines
            .into_iter()
            .rposition(|l| l.cells.iter().any(|c| *c != BLANK))
            .map_or(0, |n| n as i32 + 1)
    }
    fn insert(&mut self, count: i32) {
        let x = self.s.at.x as usize;
        let n = count.unsigned_abs().min((self.cols - self.s.at.x) as u32) as usize;
        self.touch(
            self.s.at,
            Pos {
                y: self.s.at.y,
                x: self.cols,
            },
        );
        let fill = self.erase.clone();
        let line = self.row();
        line.mend(x);
        if count < 0 {
            line.mend(x + n);
            line.cells[x..].rotate_left(n);
            let end = line.cells.len() - n;
            line.cells[end..].fill(fill);
        } else {
            line.cells[x..].rotate_right(n);
            line.cells[x..x + n].fill(fill);
        }
    }
    fn swap(&mut self, alternate: bool, reset: bool, keep: bool) {
        let reset = reset && alternate;
        if alternate != self.alternate {
            self.alternate = alternate;
            let lines = std::mem::take(&mut self.lines);
            self.lines = std::mem::replace(&mut self.other, lines.into()).into();
            self.hidden = if alternate {
                self.used(&self.other) as usize
            } else {
                0
            };
            let old = self.s;
            if !reset {
                self.s = self.s2;
                if keep {
                    self.s.at = old.at;
                }
            }
            self.s2 = old;
            self.view = self.view.max(-self.above());
        }
        if reset {
            self.clear(false, true, true);
        }
        self.output = true;
    }
    fn save(&mut self) {
        self.s.saved = Saved {
            at: self.s.at,
            fg: self.fg,
            bg: self.bg,
            flags: self.flags,
            line: self.line,
            cset: self.s.cset,
            set: self.sets[self.s.cset],
            utf: self.s.utf,
            wrapnext: self.s.wrapnext,
            acs: self.s.acs,
        };
    }
    fn restore(&mut self) {
        let v = self.s.saved;
        self.s.at = Pos {
            x: v.at.x.min(self.cols - 1),
            y: v.at.y.min(self.rows - 1),
        };
        (self.fg, self.bg, self.flags, self.line) = (v.fg, v.bg, v.flags, v.line);
        self.s.cset = v.cset;
        self.sets[v.cset] = v.set;
        self.s.utf = v.utf;
        self.s.wrapnext = v.wrapnext && self.s.at.x == self.cols - 1;
        self.s.acs = v.acs;
        self.set_erase();
        self.output = true;
    }
    /// Returns to the initial state. `clear` also empties the screen.
    pub fn reset(&mut self, clear: bool) {
        let o = self.o.clone();
        let mut new = Self::new(&o, self.cols as u16, self.rows as u16);
        self.swap(false, false, false);
        std::mem::swap(&mut new.lines, &mut self.lines);
        std::mem::swap(&mut new.back, &mut self.back);
        new.recent = self.recent;
        new.info = self.info.clone();
        new.title = std::mem::take(&mut self.title);
        new.icon = std::mem::take(&mut self.icon);
        new.actions = std::mem::take(&mut self.actions);
        new.log = self.log.take();
        new.colours = std::mem::take(&mut self.colours);
        new.reset_132 = self.reset_132;
        if self.printing {
            new.actions.push(Action::PrintEnd);
        }
        *self = new;
        if clear {
            self.clear(false, true, true);
        }
        self.s.at.y = self.used(&self.lines);
        if self.s.at.y == self.rows {
            self.s.at.y -= 1;
            self.scroll(0, self.rows - 1, 1, true);
        }
        self.output = true;
    }
    pub fn clear_scrollback(&mut self) {
        if self.start.y < 0 {
            self.deselect();
        }
        self.back.clear();
        self.recent = 0;
        self.view = 0;
    }
    /// Breaks the long lines again for another width.
    fn reflow(&mut self, cols: usize, rows: usize) {
        let old = self.cols as usize;
        let behind = self.back.len();
        let used = (self.used(&self.lines).max(self.s.at.y + 1)) as usize;
        // These lines of the scrollback stay there
        let fixed = behind - self.recent.min(behind);
        let mut places =
            [self.s.at, self.s.saved.at].map(|p| (behind + p.y.max(0) as usize, p.x as usize));
        let mut found = places;
        let mut boundary = 0;
        let mut out: VecDeque<Line> = VecDeque::with_capacity(behind + used);
        let mut from: Vec<Line> = std::mem::take(&mut self.back).into();
        from.extend(std::mem::take(&mut self.lines).into_iter().take(used));
        let mut text: Vec<Cell> = vec![];
        let mut marks: Vec<(usize, usize)> = vec![];
        let count = from.len();
        for (i, mut line) in from.into_iter().enumerate() {
            if i == fixed && text.is_empty() {
                boundary = out.len();
            }
            for (k, place) in places.iter_mut().enumerate() {
                if place.0 == i {
                    marks.push((k, text.len() + place.1));
                    place.0 = usize::MAX;
                }
            }
            if line.size != Size::Normal {
                line.width(cols);
                for (k, at) in marks.drain(..) {
                    found[k] = (out.len(), at);
                }
                out.push_back(line);
                continue;
            }
            let wrapped = line.wrapped && i + 1 < count;
            if wrapped {
                line.cells.resize(old, BLANK);
                if line.short {
                    line.cells.pop();
                }
            } else {
                line.trim();
            }
            text.append(&mut line.cells);
            if wrapped {
                continue;
            }
            let mut start = 0;
            loop {
                let mut end = (start + cols).min(text.len());
                let short = end < text.len() && text[end].c == WIDE && cols > 1;
                end -= short as usize;
                let last = end >= text.len();
                marks.retain(|(k, at)| {
                    let here = (start..end).contains(at) || last;
                    if here {
                        found[*k] = (out.len(), at - start);
                    }
                    !here
                });
                let mut cells = text[start..end].to_vec();
                if last {
                    cells.shrink_to_fit();
                }
                out.push_back(Line {
                    cells,
                    size: Size::Normal,
                    wrapped: !last,
                    short,
                });
                if last {
                    break;
                }
                start = end;
            }
            text.clear();
            if i < fixed {
                boundary = out.len();
            }
        }
        let cursor = found[0].0;
        let top = out.len().saturating_sub(rows).max(boundary).min(cursor);
        self.lines = out.split_off(top);
        self.back = out;
        self.recent = top.saturating_sub(boundary);
        self.lines.truncate(rows);
        let y = |line: usize| line as i32 - top as i32;
        self.s.at = Pos {
            y: y(cursor),
            x: found[0].1 as i32,
        };
        self.s.saved.at = Pos {
            y: y(found[1].0).max(0),
            x: found[1].1 as i32,
        };
        // Lines are as wide as the screen, except in the scrollback
        for line in &mut self.lines {
            line.width(cols);
        }
        for line in &mut self.back {
            line.trim();
        }
    }
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = (i32::from(cols.max(1)), i32::from(rows.max(1)));
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        self.deselect();
        self.joined = None;
        let alternate = self.alternate;
        self.swap(false, false, false);
        if cols != self.cols && self.o.reflow {
            self.reflow(cols as usize, rows as usize);
        }
        while (self.lines.len() as i32) < rows {
            let line = if self.recent > 0 {
                self.recent -= 1;
                self.back.pop_back()
            } else {
                None
            };
            match line {
                Some(line) => {
                    self.lines.push_front(line);
                    self.s.at.y += 1;
                    self.s.saved.at.y += 1;
                }
                None => self.lines.push_back(Line::default()),
            }
        }
        while self.lines.len() as i32 > rows {
            if self.s.at.y < self.lines.len() as i32 - 1 {
                self.lines.pop_back();
            } else {
                let mut line = self.lines.pop_front().unwrap();
                line.trim();
                self.back.push_back(line);
                self.recent += 1;
                self.s.at.y -= 1;
                self.s.saved.at.y -= 1;
            }
        }
        while self.back.len() > self.o.scrollback as usize {
            self.back.pop_front();
        }
        self.recent = self.recent.min(self.back.len());
        for line in &mut self.lines {
            line.width(cols as usize);
        }
        self.other = vec![Line::new(cols as usize, &BLANK); rows as usize];
        self.hidden = 0;
        let old = self.tabs.len() as i32;
        self.tabs.truncate(cols as usize);
        self.tabs.extend((old..cols).map(|x| x % 8 == 0));
        (self.cols, self.rows) = (cols, rows);
        for s in [&mut self.s, &mut self.s2] {
            (s.top, s.bottom, s.wrapnext) = (0, rows - 1, false);
            for p in [&mut s.at, &mut s.saved.at] {
                p.x = p.x.clamp(0, cols - 1);
                p.y = p.y.clamp(0, rows - 1);
            }
        }
        self.s2.at = Pos::default();
        self.view = 0;
        self.swap(alternate, false, false);
    }

    // ---------------------------------------------------------------- input
    fn utf(&self) -> bool {
        self.s.utf || self.charset.is_utf8()
    }
    /// Handles data from the server.
    pub fn feed(&mut self, data: &[u8]) {
        for b in data {
            self.byte(*b);
        }
        self.settle();
    }
    /// Applies the scrollback policy after some output.
    fn settle(&mut self) {
        if std::mem::take(&mut self.output) && self.o.scroll_output {
            self.view = 0;
        }
    }
    fn byte(&mut self, b: u8) {
        if self.printing {
            self.printed.push(b);
            let ended = self.printed.ends_with(b"\x1b[4i") || self.printed.ends_with(b"\x9b4i");
            if self.print_only {
                if ended {
                    self.end_print();
                }
                return;
            }
        }
        if self.state != State::Ground {
            return self.control(u32::from(b), None);
        }
        loop {
            let set = if self.s.utf {
                &mut self.utf8
            } else {
                &mut self.charset
            };
            match set.decode(b) {
                Decoded::Partial => return,
                Decoded::Char(c) => return self.control(c as u32, Some(c)),
                Decoded::Invalid => return self.control(0xfffd, Some('\u{fffd}')),
                Decoded::Again => {
                    self.control(0xfffd, Some('\u{fffd}'));
                    if self.state != State::Ground {
                        return self.control(u32::from(b), None);
                    }
                }
            }
        }
    }
    fn end_print(&mut self) {
        for end in [&b"\x1b[4i"[..], b"\x1b[?4i", b"\x9b4i"] {
            if self.printed.ends_with(end) {
                self.printed.truncate(self.printed.len() - end.len());
            }
        }
        self.actions
            .push(Action::Print(std::mem::take(&mut self.printed)));
        self.actions.push(Action::PrintEnd);
        (self.printing, self.print_only) = (false, false);
    }
    fn send(&mut self, data: impl Into<Vec<u8>>) {
        self.actions.push(Action::Send(data.into()));
    }
    fn control(&mut self, c: u32, graphic: Option<char>) {
        let mut c = c;
        let controls = matches!(
            self.state,
            State::Ground | State::Escape | State::Csi | State::Osc
        );
        if controls && (0x80..0xa0).contains(&c) && !self.vt52 {
            if c == 0x9a {
                return;
            }
            if self.state != State::Osc {
                self.state = State::Escape;
                self.query = 0;
                c -= 0x40;
            }
        }
        if controls && c == 0x7f {
            if self.s.at.x > 0 && !self.s.wrapnext {
                self.s.at.x -= 1;
            }
            self.s.wrapnext = false;
            if !self.o.no_backspace {
                let (x, fill) = (self.s.at.x as usize, self.erase.clone());
                let last = self.cols as usize;
                let line = self.row();
                line.mend(x);
                if x + 1 < last {
                    line.mend(x + 1);
                }
                line.cells[x] = fill;
            }
            self.output = true;
            return;
        }
        if controls && c < 32 {
            return self.c0(c as u8);
        }
        match self.state {
            State::Ground => {
                let c = graphic.unwrap_or('\u{fffd}');
                let c = self.translate(c);
                self.print(c);
                self.last = Some(c);
            }
            State::Escape => self.escape(c as u8),
            State::Csi => self.csi(c as u8),
            State::Osc => self.osc_start(c as u8),
            State::OscText => match c as u8 {
                b'\n' | b'\r' => self.state = State::Ground,
                0x1b => self.state = State::OscEnd,
                7 => self.osc(),
                0x9c if !self.utf() => self.osc(),
                0xc2 if self.utf() => self.state = State::OscUtf,
                b if self.text.len() < 2048 => self.text.push(b),
                _ => {}
            },
            State::OscEnd => {
                if c == u32::from(b'\\') {
                    self.osc();
                } else {
                    // Another sequence interrupted the string
                    self.state = State::Escape;
                    self.query = 0;
                    self.escape(c as u8);
                }
            }
            State::OscUtf => {
                if c == 0x9c {
                    return self.osc();
                }
                self.text.extend([0xc2, c as u8]);
                self.state = State::OscText;
            }
            State::OscPalette => {
                let base = if self.text.is_empty() { 22 } else { 16 };
                let Some(n) = (c as u8 as char).to_digit(base) else {
                    self.state = State::Ground;
                    return;
                };
                self.text.push(n as u8);
                if self.text.len() == 7 {
                    let t = std::mem::take(&mut self.text);
                    let index = u32::from(t[0]) + if t[0] >= 16 { 240 } else { 0 };
                    let rgb = [t[1] * 16 + t[2], t[3] * 16 + t[4], t[5] * 16 + t[6]];
                    self.colours.retain(|(i, _)| *i != index);
                    self.colours.push((index, rgb));
                    self.actions.push(Action::Redraw);
                    self.state = State::Ground;
                }
            }
            State::Vt52 => self.vt52_escape(c as u8),
            State::Vt52Row => self.state = State::Vt52Column(c as i32 - 32),
            State::Vt52Column(row) => {
                self.state = State::Ground;
                self.go(c as i32 - 32, row, 0);
            }
            State::Vt52Colour(foreground) => {
                self.state = State::Ground;
                let index = c & 15;
                if foreground {
                    self.fg = index;
                } else {
                    self.bg = index;
                }
                self.set_erase();
            }
        }
    }
    fn log(&mut self, c: char) {
        if let Some(log) = &mut self.log {
            log.push(c);
        }
    }
    fn c0(&mut self, c: u8) {
        match c {
            5 => {
                let text = self.charset.encode(&self.o.answerback);
                self.send(text);
            }
            7 if self.state == State::Osc => self.osc(),
            7 => self.bell(),
            8 => {
                if self.s.wrapnext {
                    self.s.wrapnext = false;
                } else if self.s.at.x > 0 {
                    self.s.at.x -= 1;
                } else if self.s.at.y > 0 && self.s.wrap {
                    self.s.at.x = self.cols - 1;
                    self.s.at.y -= 1;
                    if self.s.at.x > 0 && self.row().short {
                        self.s.at.x -= 1;
                    }
                }
                self.output = true;
            }
            9 => {
                let x = self.s.at.x + 1;
                let next = (x..self.cols - 1).find(|x| self.tabs[*x as usize]);
                let mut limit = self.cols - 1;
                if self.row().size != Size::Normal {
                    limit = self.cols / 2 - 1;
                }
                self.s.at.x = next.unwrap_or(self.cols - 1).min(limit.max(0));
                self.output = true;
            }
            10..=12 => {
                self.newline();
                if self.o.crlf {
                    self.s.at.x = 0;
                }
                self.s.wrapnext = false;
                self.output = true;
                self.log('\n');
            }
            13 => {
                self.s.at.x = 0;
                self.s.wrapnext = false;
                self.output = true;
                if self.o.lfcr {
                    self.newline();
                }
                self.log('\r');
            }
            14 => self.s.cset = 1,
            15 => self.s.cset = 0,
            27 if self.state == State::Osc => self.state = State::OscEnd,
            27 if self.vt52 => self.state = State::Vt52,
            27 => {
                self.state = State::Escape;
                self.query = 0;
            }
            _ => {}
        }
    }
    fn bell(&mut self) {
        let (now, o) = (Instant::now(), &self.o);
        let window = Duration::from_secs(o.bell_seconds.into());
        if !self.overloaded {
            self.bells.push_back(now);
        }
        while self.bells.front().is_some_and(|t| now - *t > window) {
            self.bells.pop_front();
        }
        if o.bell_overload {
            let silence = Duration::from_secs(o.bell_silence.into());
            if self.overloaded && now - self.last_bell >= silence {
                self.overloaded = false;
            } else if !self.overloaded && self.bells.len() >= o.bell_count as usize {
                self.overloaded = true;
            }
        }
        self.last_bell = now;
        if !o.bell_overload || !self.overloaded {
            self.actions.push(Action::Bell);
        }
        self.output = true;
    }
    /// Applies the selected graphic set.
    fn translate(&self, c: char) -> char {
        if self.utf() && !(self.o.utf8_line_draw && c.is_ascii()) {
            return c;
        }
        let set = match self.s.acs {
            1 => Set::Sco,
            2 => {
                let mut dos = Charset::new("CP437");
                return match dos.decode(c as u32 as u8 ^ 0x80) {
                    Decoded::Char(c) => c,
                    _ => c,
                };
            }
            _ => self.sets[self.s.cset],
        };
        match set {
            Set::Ascii => c,
            Set::British if c == '}' => '£',
            Set::British => c,
            Set::Line if self.o.line_draw == 1 => poor_line(line_drawing(c)),
            Set::Line => line_drawing(c),
            Set::Sco if c.is_ascii() => c,
            Set::Sco => {
                let bytes = self.charset.encode(&c.to_string());
                let mut dos = Charset::new("CP437");
                match dos.decode(bytes.first().copied().unwrap_or(b'?')) {
                    Decoded::Char(c) => c,
                    _ => c,
                }
            }
        }
    }
    fn width(&self, c: char) -> usize {
        // Formatting characters have no width, and the soft hyphen has one column
        match c {
            '\u{ad}' => 1,
            _ if self.o.cjk_wide => c.width_cjk().unwrap_or(0),
            _ => c.width().unwrap_or(0),
        }
    }
    /// Adds a character to the symbol before the cursor if both form only one.
    fn join(&mut self, c: char, width: usize) -> bool {
        // These never join, and long texts are full of them
        if !self.o.graphemes || matches!(c, '\u{2e80}'..='\u{a4cf}' | '\u{ac00}'..='\u{d7a3}') {
            return false;
        }
        let Some((at, after, pending)) = self.joined else {
            return false;
        };
        if (after, pending) != (self.s.at, self.s.wrapnext) || at.y != after.y {
            return false;
        }
        let x = at.x as usize;
        let cell = &self.row().cells[x];
        if cell.c.is_ascii() {
            return false;
        }
        let marks = cell.marks.as_deref().map_or("", String::as_str);
        if marks.len() > 100 {
            return false;
        }
        let text = format!("{}{marks}{c}", cell.c);
        if text.graphemes(true).nth(1).is_some() {
            return false;
        }
        self.touch(at, after);
        let cells = &mut self.row().cells;
        let old = 1 + cells.get(x + 1).is_some_and(|c| c.c == WIDE) as usize;
        cells[x].marks.get_or_insert_default().push(c);
        if old + width > 1 && old == 1 {
            self.widen(x);
        }
        self.joined = Some((at, self.s.at, self.s.wrapnext));
        true
    }
    /// Gives a second column to the symbol before the cursor.
    fn widen(&mut self, x: usize) {
        if x + 1 >= self.cols as usize || self.row().cells[x + 1].c == WIDE {
            return;
        }
        // Marks can also arrive when the cursor is somewhere else
        if self.s.at.x as usize != x + 1 || self.s.wrapnext {
            return;
        }
        if self.s.insert {
            self.insert(1);
        }
        let line = self.row();
        if x + 2 < line.cells.len() {
            line.mend(x + 2);
        }
        line.cells[x + 1] = Cell {
            c: WIDE,
            marks: None,
            ..line.cells[x].clone()
        };
        self.advance(1);
    }
    fn wrap_line(&mut self) {
        self.row().wrapped = true;
        self.newline();
        self.s.at.x = 0;
        self.s.wrapnext = false;
    }
    fn print(&mut self, c: char) {
        let (mut c, mut width) = (c, self.width(c));
        self.log(c);
        self.output = true;
        if width > 0 && !c.is_ascii() && self.join(c, width) {
            return;
        }
        if width == 0 {
            let x = self.s.at.x - !self.s.wrapnext as i32;
            if x >= 0 {
                let line = self.row();
                let mut x = x as usize;
                if line.cells[x].c == WIDE && x > 0 {
                    x -= 1;
                }
                let marks = line.cells[x].marks.get_or_insert_default();
                if marks.chars().count() < 32 {
                    marks.push(c);
                }
                // This character asks for the coloured picture, which is wide
                if c == '\u{fe0f}' && self.o.graphemes {
                    let base = self.row().cells[x].c;
                    if format!("{base}{c}").width() == 2 {
                        self.widen(x);
                    }
                }
                self.joined = Some((
                    Pos {
                        x: x as i32,
                        ..self.s.at
                    },
                    self.s.at,
                    self.s.wrapnext,
                ));
            }
            return;
        }
        if self.s.wrapnext && self.s.wrap {
            self.wrap_line();
        }
        if self.s.insert {
            self.insert(width as i32);
        }
        let from = self.s.at;
        self.touch(
            from,
            Pos {
                x: from.x + width as i32,
                ..from
            },
        );
        if width == 2 && self.s.at.x >= self.cols - 1 {
            if self.cols < 2 || !self.s.wrap {
                (c, width) = ('\u{fffd}', 1);
            } else {
                let (x, fill) = (self.s.at.x as usize, self.erase.clone());
                let line = self.row();
                line.mend(x);
                line.cells[x] = fill;
                line.short = true;
                self.wrap_line();
            }
        }
        let cell = Cell {
            c,
            marks: None,
            fg: self.fg,
            bg: self.bg,
            line: self.line,
            flags: self.flags,
            link: self.link,
        };
        let x = self.s.at.x as usize;
        let line = self.row();
        line.mend(x);
        if x + width < line.cells.len() {
            line.mend(x + width);
        }
        if width == 2 {
            line.cells[x + 1] = Cell {
                c: WIDE,
                ..cell.clone()
            };
        }
        line.cells[x] = cell;
        let at = self.s.at;
        self.advance(width as i32);
        self.joined = Some((at, self.s.at, self.s.wrapnext));
    }
    fn advance(&mut self, width: i32) {
        self.s.at.x += width;
        if self.s.at.x >= self.cols {
            self.s.at.x = self.cols - 1;
            if self.s.wrap {
                if self.vt52 {
                    self.wrap_line();
                } else {
                    self.s.wrapnext = true;
                }
            }
        }
    }
    fn escape(&mut self, c: u8) {
        if (b' '..=b'/').contains(&c) {
            self.query = if self.query == 0 {
                u32::from(c)
            } else {
                u32::MAX
            };
            return;
        }
        self.state = State::Ground;
        let remote_charset = !self.o.no_charset;
        match (c, char::from_u32(self.query).unwrap_or('\u{fffd}')) {
            (b'[', '\0') => {
                self.state = State::Csi;
                self.args = vec![None];
                self.subs = 0;
                self.query = 0;
            }
            (b']' | b'P' | b'X' | b'^' | b'_', '\0') => {
                self.state = State::Osc;
                self.string = if c == b']' {
                    StringKind::Osc
                } else {
                    StringKind::Other
                };
                self.text.clear();
                self.args = vec![Some(0)];
            }
            (b'7', '\0') => self.save(),
            (b'8', '\0') => self.restore(),
            (b'=', '\0') => self.app_keypad = true,
            (b'>', '\0') => self.app_keypad = false,
            (b'D' | b'E', '\0') => {
                if c == b'E' {
                    self.s.at.x = 0;
                }
                self.newline();
                self.s.wrapnext = false;
                self.output = true;
            }
            (b'M', '\0') => self.reverse_index(),
            (b'Z', '\0') => self.send(self.answer.clone()),
            (b'c', '\0') => {
                self.reset(true);
                self.colours.clear();
                self.actions.push(Action::Reset);
                if std::mem::take(&mut self.reset_132) && !self.o.no_resize {
                    self.actions.push(Action::Resize(80, self.rows as u16));
                }
            }
            (b'H', '\0') => self.tabs[self.s.at.x as usize] = true,
            (b'8', '#') => {
                let cell = Cell { c: 'E', ..BLANK };
                let line = Line::new(self.cols as usize, &cell);
                self.lines.iter_mut().for_each(|l| *l = line.clone());
                self.deselect();
                self.output = true;
            }
            (b'3'..=b'6', '#') => {
                self.row().size = match c {
                    b'3' => Size::Top,
                    b'4' => Size::Bottom,
                    b'5' => Size::Normal,
                    _ => Size::Wide,
                };
                self.output = true;
            }
            (_, side @ ('(' | ')')) if remote_charset => {
                self.sets[(side == ')') as usize] = match c {
                    b'A' => Set::British,
                    b'B' => Set::Ascii,
                    b'0' => Set::Line,
                    b'U' => Set::Sco,
                    _ => return,
                };
            }
            (b'8' | b'G', '%') if remote_charset => self.s.utf = true,
            (b'@', '%') if remote_charset => self.s.utf = false,
            _ => {}
        }
    }
    fn reverse_index(&mut self) {
        if self.s.at.y == self.s.top {
            self.scroll(self.s.top, self.s.bottom, -1, true);
        } else if self.s.at.y > 0 {
            self.s.at.y -= 1;
        }
        self.s.wrapnext = false;
        self.output = true;
    }
    fn vt52_escape(&mut self, c: u8) {
        self.state = State::Ground;
        let Pos { x, y } = self.s.at;
        match c {
            b'A' => self.go(x, y - 1, 1),
            b'B' => self.go(x, y + 1, 1),
            b'C' => self.go(x + 1, y, 1),
            b'D' => self.go(x - 1, y, 1),
            b'F' => (self.s.cset, self.sets[0]) = (0, Set::Line),
            b'G' => (self.s.cset, self.sets[0]) = (0, Set::Ascii),
            b'H' => self.go(0, 0, 0),
            b'I' => {
                if y == 0 {
                    self.scroll(0, self.rows - 1, -1, true);
                } else {
                    self.s.at.y -= 1;
                }
                self.s.wrapnext = false;
                self.output = true;
            }
            b'J' => self.clear(false, false, true),
            b'K' => self.clear(true, false, true),
            b'Y' => self.state = State::Vt52Row,
            b'Z' => self.send(&b"\x1b/Z"[..]),
            b'=' => self.app_keypad = true,
            b'>' => self.app_keypad = false,
            b'<' => {
                self.vt52 = false;
                self.real_blink = self.o.blink_text;
            }
            b'E' => {
                self.go(0, 0, 0);
                self.clear(false, false, true);
            }
            b'L' if y <= self.s.bottom => self.scroll(y, self.s.bottom, -1, false),
            b'M' if y <= self.s.bottom => self.scroll(y, self.s.bottom, 1, true),
            b'b' => self.state = State::Vt52Colour(true),
            b'c' => self.state = State::Vt52Colour(false),
            b'd' => self.clear(false, true, false),
            b'e' => self.cursor_on = true,
            b'f' => self.cursor_on = false,
            b'j' => self.save(),
            b'k' => self.restore(),
            b'l' => {
                self.clear(true, true, true);
                self.go(0, y, 0);
            }
            b'o' => self.clear(true, true, false),
            b'p' => self.flags |= REVERSE,
            b'q' => self.flags &= !REVERSE,
            b'v' => self.s.wrap = true,
            b'w' => {
                self.s.wrap = false;
                self.s.wrapnext = false;
            }
            b'R' => {
                self.vt52_bold = false;
                (self.fg, self.bg, self.flags) = (self.default_fg, self.default_bg, 0);
                self.set_erase();
            }
            b'S' => self.flags |= UNDERLINE,
            b'W' => self.flags &= !UNDERLINE,
            b'U' => {
                self.vt52_bold = true;
                self.flags |= BOLD;
            }
            b'T' => {
                self.vt52_bold = false;
                self.flags &= !BOLD;
            }
            _ => {}
        }
    }
    fn arg(&self, i: usize, default: u32) -> u32 {
        match self.args.get(i).copied().flatten() {
            None | Some(0) => default,
            Some(n) => n,
        }
    }
    /// A count, limited to something that makes sense on the screen.
    fn count(&self, i: usize) -> i32 {
        self.arg(i, 1).min(self.cols.max(self.rows) as u32) as i32
    }
    fn csi(&mut self, c: u8) {
        match c {
            b'0'..=b'9' => {
                if let Some(last) = self.args.last_mut() {
                    let digit = u32::from(c - b'0');
                    *last = Some(last.unwrap_or(0).saturating_mul(10).saturating_add(digit));
                }
                return;
            }
            b';' | b':' => {
                if self.args.len() < 32 {
                    self.subs |= u64::from(c == b':') << self.args.len();
                    self.args.push(None);
                }
                return;
            }
            b'$' if self.query == u32::from(b'?') => {
                self.query = ASK_MODE;
                return;
            }
            0..=b'?' => {
                self.query = if self.query == 0 {
                    u32::from(c)
                } else {
                    u32::MAX
                };
                return;
            }
            _ => self.state = State::Ground,
        }
        let Pos { x, y } = self.s.at;
        let n = self.count(0);
        let plain = self.args[0];
        let base = if self.s.origin { self.s.top } else { 0 };
        let limits = if self.s.origin { 2 } else { 0 };
        match (c, char::from_u32(self.query).unwrap_or('\u{fffd}')) {
            (b'A', '\0') => self.go(x, y - n, 1),
            (b'B' | b'e', '\0') => self.go(x, y + n, 1),
            (b'C' | b'a', '\0') => self.go(x + n, y, 1),
            (b'D', '\0') => self.go(x - n, y, 1),
            (b'E', '\0') => self.go(0, y + n, 1),
            (b'F', '\0') => self.go(0, y - n, 1),
            (b'G' | b'`', '\0') => self.go(n - 1, y, 0),
            (b'd', '\0') => self.go(x, base + n - 1, limits),
            (b'H' | b'f', '\0') => {
                let column = self.count(1) - 1;
                self.go(column, base + n - 1, limits);
            }
            (b'b', '\0') => {
                if let Some(last) = self.last {
                    let most = (self.rows * self.cols) as u32;
                    for _ in 0..self.arg(0, 1).min(most) {
                        self.print(last);
                    }
                }
            }
            (b'J', '\0') => {
                match self.arg(0, 0) {
                    0 => self.clear(false, false, true),
                    1 => self.clear(false, true, false),
                    2 => self.clear(false, true, true),
                    3 if !self.o.no_clear_scrollback => self.clear_scrollback(),
                    _ => {}
                }
                self.output = true;
            }
            (b'K', '\0') => match self.arg(0, 0) {
                0 => self.clear(true, false, true),
                1 => self.clear(true, true, false),
                2 => self.clear(true, true, true),
                _ => {}
            },
            (b'L', '\0') if y <= self.s.bottom => {
                self.scroll(y, self.s.bottom, -n, false);
                self.output = true;
            }
            (b'M', '\0') if y <= self.s.bottom => {
                self.scroll(y, self.s.bottom, n, true);
                self.output = true;
            }
            (b'@', '\0') => {
                self.insert(n);
                self.output = true;
            }
            (b'P', '\0') => {
                self.insert(-n);
                self.output = true;
            }
            (b'S', '\0') | (b'T', '\0') => {
                let n = if c == b'S' { n } else { -n };
                self.scroll(self.s.top, self.s.bottom, n, true);
                self.s.wrapnext = false;
                self.output = true;
            }
            (b'X', '\0') => {
                let end = (x + n).min(self.cols);
                self.touch(self.s.at, Pos { y, x: end });
                let fill = self.erase.clone();
                let line = self.row();
                line.mend(x as usize);
                line.mend(end as usize);
                line.cells[x as usize..end as usize].fill(fill);
                self.output = true;
            }
            (b'Z', '\0') => {
                for _ in 0..n {
                    let before = (0..self.s.at.x).rev().find(|x| self.tabs[*x as usize]);
                    self.s.at.x = before.unwrap_or(0);
                }
                self.output = true;
            }
            (b'c', '\0') => self.send(self.answer.clone()),
            (b'c', '>') => self.send(&b"\x1b[>0;136;0c"[..]),
            (b'n', '\0') => match plain {
                Some(5) => self.send(&b"\x1b[0n"[..]),
                Some(6) => self.send(format!("\x1b[{};{}R", y + 1, x + 1)),
                _ => {}
            },
            (b'x', '\0') if self.arg(0, 0) <= 1 => {
                let kind = self.arg(0, 0) + 2;
                self.send(format!("\x1b[{kind};1;1;112;112;1;0x"));
            }
            (b'h' | b'l', kind @ ('\0' | '?')) => {
                for i in 0..self.args.len() {
                    let mode = self.args[i].unwrap_or(0);
                    if kind == '?' {
                        self.private_mode(mode, c == b'h');
                    } else {
                        self.ansi_mode(mode, c == b'h');
                    }
                }
            }
            (b'i', kind @ ('\0' | '?')) if self.args.len() == 1 => match plain {
                Some(5) if !self.o.printer.is_empty() => {
                    (self.printing, self.print_only) = (true, kind == '\0');
                    self.printed.clear();
                }
                Some(4) if self.printing => self.end_print(),
                _ => {}
            },
            (b'g', '\0') if self.args.len() == 1 => match self.arg(0, 0) {
                0 => self.tabs[x as usize] = false,
                3 => self.tabs.fill(false),
                _ => {}
            },
            (b'r', '\0') if self.args.len() <= 2 => {
                let top = n.min(self.rows) - 1;
                let bottom = self.arg(1, self.rows as u32).min(self.rows as u32) as i32 - 1;
                if bottom > top {
                    (self.s.top, self.s.bottom) = (top, bottom);
                    self.s.at = Pos {
                        x: 0,
                        y: if self.s.origin { top } else { 0 },
                    };
                    self.output = true;
                }
            }
            (b'm', '\0') => self.attributes(),
            (b'q', ' ') => {
                self.cursor_style = match self.arg(0, 0) {
                    n @ 1..=6 => Some((((n - 1) / 2) as u8, n % 2 == 1)),
                    _ => None,
                };
                self.output = true;
            }
            (b'p', _) if self.query == ASK_MODE => {
                let mode = self.arg(0, 0);
                let on = match mode {
                    1 => self.app_cursor,
                    5 => self.reverse_video,
                    6 => self.s.origin,
                    7 => self.s.wrap,
                    25 => self.cursor_on,
                    47 | 1047 | 1049 => self.alternate,
                    1000 => self.mouse_mode == 1,
                    1002 => self.mouse_mode == 2,
                    1003 => self.mouse_mode == 3,
                    1004 => self.focus_events,
                    1006 => self.mouse_sgr,
                    1015 => self.mouse_urxvt,
                    2004 => self.bracketed,
                    2026 => self.busy.is_some(),
                    2027 => self.o.graphemes,
                    _ => return self.send(format!("\x1b[?{mode};0$y")),
                };
                // The third value means that it cannot be changed
                let state = match (on, mode) {
                    (true, 2027) => 3,
                    (false, 2027) => 4,
                    (true, _) => 1,
                    _ => 2,
                };
                self.send(format!("\x1b[?{mode};{state}$y"));
            }
            (b's', '\0') => self.save(),
            (b'u', '\0') => self.restore(),
            (b't', '\0') => self.window_command(),
            (b'|', '*') if self.args.len() == 1 && self.arg(0, 0) > 0 => {
                self.ask_size(self.cols, self.arg(0, 0) as i32)
            }
            (b'|', '$') if self.args.len() <= 1 => {
                let cols = self.arg(0, self.o.cols.into()) as i32;
                self.ask_size(cols, self.rows);
            }
            (b'c', '=') => {
                self.cursor_on = self.arg(0, 0) != 0;
                self.big_cursor = self.arg(0, 0) == 2;
                self.output = true;
            }
            (b'C', '=') if self.args.len() >= 2 => {
                self.cursor_on = self.args[0] <= self.args[1];
                self.output = true;
            }
            (b'D', '=') => {
                self.real_blink = false;
                if self.arg(0, 0) >= 1 {
                    self.flags |= BLINK;
                } else {
                    self.flags &= !BLINK;
                }
            }
            (b'E', '=') => self.real_blink = self.arg(0, 0) >= 1,
            (b'F' | b'G', '=') if self.arg(0, 0) < 16 => {
                let index = self.arg(0, 0);
                let colour = [0, 4, 2, 6, 1, 5, 3, 7][index as usize & 7] | index & 8;
                if c == b'F' {
                    (self.fg, self.default_fg) = (colour, colour);
                } else {
                    (self.bg, self.default_bg) = (colour, colour);
                }
                self.set_erase();
            }
            (b'L', '=') => {
                self.colour_erase = self.arg(0, 0) == 0;
                self.set_erase();
            }
            (b'p', '"') if plain == Some(50) => {
                let rest: Vec<_> = self.args[1..]
                    .iter()
                    .map(|a| a.unwrap_or(0).to_string())
                    .collect();
                self.answer = format!("\x1b[?{}c", rest.join(";")).into();
            }
            _ => {}
        }
    }
    fn ask_size(&mut self, cols: i32, rows: i32) {
        self.deselect();
        if !self.o.no_resize {
            let limit = |n: i32| n.clamp(1, 512) as u16;
            self.actions.push(Action::Resize(limit(cols), limit(rows)));
        }
    }
    fn ansi_mode(&mut self, mode: u32, on: bool) {
        match mode {
            4 => self.s.insert = on,
            12 => self.local_echo = !on,
            20 => self.cr_newline = on,
            34 => self.big_cursor = !on,
            _ => {}
        }
    }
    fn private_mode(&mut self, mode: u32, on: bool) {
        let alternate = on && !self.o.no_alt_screen;
        match mode {
            1 => self.app_cursor = on,
            2 => {
                self.vt52 = !on;
                self.vt52_bold = false;
                self.real_blink = on && self.o.blink_text;
            }
            3 => {
                self.ask_size(if on { 132 } else { 80 }, self.rows);
                self.reset_132 = on;
                for s in [&mut self.s, &mut self.s2] {
                    (s.top, s.bottom) = (0, self.rows - 1);
                }
                self.go(0, 0, 0);
                self.clear(false, true, true);
            }
            5 => {
                self.reverse_video = on;
                self.output = true;
            }
            6 => self.s.origin = on,
            7 => {
                self.s.wrap = on;
                self.s.wrapnext &= on;
            }
            8 => self.repeat_off = !on,
            12 => {
                let shape = self.cursor_style.map_or(self.o.cursor.min(2), |s| s.0);
                self.cursor_style = Some((shape, on));
            }
            25 => {
                self.cursor_on = on;
                self.output = true;
            }
            1004 => self.focus_events = on,
            2026 => self.busy = on.then(Instant::now),
            47 => {
                self.deselect();
                self.swap(alternate, false, false);
            }
            1000 | 1002 | 1003 => {
                self.mouse_mode = match (on, mode) {
                    (false, _) => 0,
                    (_, 1000) => 1,
                    (_, 1002) => 2,
                    _ => 3,
                };
            }
            1006 => self.mouse_sgr = on,
            1015 => self.mouse_urxvt = on,
            1047 => {
                self.deselect();
                self.swap(alternate, true, true);
            }
            1048 | 1049 => {
                let save = !self.o.no_alt_screen;
                if on && save {
                    self.save();
                }
                if mode == 1049 {
                    self.deselect();
                    self.swap(alternate, true, false);
                }
                if !on && save {
                    self.restore();
                }
            }
            2004 => self.bracketed = on,
            _ => {}
        }
    }
    fn attributes(&mut self) {
        let mut i = 0;
        while i < self.args.len() {
            let n = self.args[i].unwrap_or(0);
            let mut next = i + 1;
            while next < self.args.len() && self.subs >> next & 1 == 1 {
                next += 1;
            }
            // Arguments after colons belong to the number before them
            let sub: Vec<Option<u32>> = self.args[i + 1..next].to_vec();
            let bright = !self.o.no_charset;
            match n {
                0 => {
                    (self.fg, self.bg, self.flags) = (self.default_fg, self.default_bg, 0);
                    self.line = SAME;
                }
                1 => self.flags |= BOLD,
                2 => self.flags |= DIM,
                3 => self.flags |= ITALIC,
                4 | 21 => {
                    let shape = match sub.first() {
                        _ if n == 21 => 1,
                        Some(Some(0)) => {
                            self.flags &= !(UNDERLINE | LINE_SHAPE);
                            i = next;
                            continue;
                        }
                        Some(Some(n @ 2..=5)) => *n as u16 - 1,
                        _ => 0,
                    };
                    self.flags = self.flags & !LINE_SHAPE | UNDERLINE | shape << LINE_SHIFT;
                }
                5 => self.flags |= BLINK,
                6 => {
                    self.real_blink = false;
                    self.flags |= BLINK;
                }
                7 => self.flags |= REVERSE,
                8 => self.flags |= HIDDEN,
                9 => self.flags |= STRIKE,
                10..=12 if bright => self.s.acs = n as u8 - 10,
                22 => self.flags &= !(BOLD | DIM),
                23 => self.flags &= !ITALIC,
                24 => self.flags &= !(UNDERLINE | LINE_SHAPE),
                25 => self.flags &= !BLINK,
                27 => self.flags &= !REVERSE,
                28 => self.flags &= !HIDDEN,
                29 => self.flags &= !STRIKE,
                30..=37 => self.fg = n - 30,
                90..=97 => self.fg = n - 90 + 8,
                39 => self.fg = FG,
                40..=47 => self.bg = n - 40,
                100..=107 => self.bg = n - 100 + 8,
                49 => self.bg = BG,
                53 => self.flags |= OVERLINE,
                55 => self.flags &= !OVERLINE,
                59 => self.line = SAME,
                38 | 48 | 58 => {
                    let colon = !sub.is_empty();
                    let list = if colon { &sub[..] } else { &self.args[next..] };
                    let at = |k: usize| list.get(k).copied().flatten().unwrap_or(0) & 255;
                    // The form with colons may name a colour space before the components
                    let first = 1 + (colon && list.len() > 4) as usize;
                    let (colour, used) = match at(0) {
                        5 if list.len() > 1 => (Some(at(1)), 2),
                        2 if list.len() > first + 2 => {
                            let rgb = at(first) << 16 | at(first + 1) << 8 | at(first + 2);
                            (Some(RGB | rgb), first + 3)
                        }
                        _ => (None, 0),
                    };
                    if !colon {
                        next += used;
                    }
                    if let Some(colour) = colour {
                        match n {
                            38 => self.fg = colour,
                            48 => self.bg = colour,
                            _ => self.line = colour,
                        }
                    }
                }
                _ => {}
            }
            i = next;
        }
        self.set_erase();
    }
    fn window_command(&mut self) {
        let n = self.arg(0, 0);
        if self.args.len() <= 1 && !(1..24).contains(&n) {
            return self.ask_size(self.cols, self.arg(0, 24) as i32);
        }
        let number = |i| self.arg(i, 0).min(32767) as i32;
        match n {
            1 | 2 => self.actions.push(Action::Minimise(n == 2)),
            3 if self.args.len() >= 3 && !self.o.no_resize => {
                self.actions.push(Action::Move(number(1), number(2)));
            }
            4..=6 => self.actions.push(Action::Front(n != 6)),
            7 => self.actions.push(Action::Redraw),
            8 if self.args.len() >= 3 => {
                let cols = self.arg(2, self.o.cols.into()) as i32;
                self.ask_size(cols, self.arg(1, self.o.rows.into()) as i32);
            }
            9 if self.args.len() >= 2 => self.actions.push(Action::Maximise(number(1) != 0)),
            11 => {
                let state = if self.info.minimised { 2 } else { 1 };
                self.send(format!("\x1b[{state}t"));
            }
            13 => self.send(format!("\x1b[3;{};{}t", self.info.pos.0, self.info.pos.1)),
            14 => self.send(format!(
                "\x1b[4;{};{}t",
                self.info.pixels.1, self.info.pixels.0
            )),
            18 => self.send(format!("\x1b[8;{};{}t", self.rows, self.cols)),
            20 | 21 if self.o.title_query != 0 => {
                let text = match (self.o.title_query, n) {
                    (1, _) => "",
                    (_, 20) => &self.icon,
                    _ => &self.title,
                };
                let kind = if n == 20 { 'L' } else { 'l' };
                self.send(format!("\x1b]{kind}{text}\x1b\\"));
            }
            _ => {}
        }
    }
    fn osc_start(&mut self, c: u8) {
        match c {
            b'P' if self.args == [Some(0)] => {
                self.state = State::OscPalette;
                self.text.clear();
            }
            b'R' if self.args == [Some(0)] => {
                self.colours.clear();
                self.actions.push(Action::Redraw);
                self.state = State::Ground;
            }
            b'W' if self.args == [Some(0)] => self.string = StringKind::Words,
            b'0'..=b'9' => {
                let last = self.args.last_mut().unwrap().get_or_insert(0);
                *last = last.saturating_mul(10).saturating_add(u32::from(c - b'0'));
            }
            0x9c if !self.utf() => self.osc(),
            b'L' if self.args[0] == Some(2) => self.args[0] = Some(1),
            b';' if self.args == [Some(4)] => self.args.push(Some(0)),
            // The character after the number only separates it from the text
            _ => {
                self.state = State::OscText;
                self.text.clear();
            }
        }
    }
    fn osc(&mut self) {
        self.state = State::Ground;
        let bytes = std::mem::take(&mut self.text);
        match self.string {
            StringKind::Words => {
                let class = self.args[0].unwrap_or(0).min(255) as u8;
                for b in bytes {
                    self.classes[b as usize] = class;
                }
            }
            StringKind::Osc => {
                let mut set = Charset::new(if self.utf() { "" } else { &self.o.charset });
                let decode = |b: u8| match set.decode(b) {
                    Decoded::Char(c) if !c.is_control() => Some(c),
                    _ => None,
                };
                let text: String = bytes.iter().copied().filter_map(decode).collect();
                let kind = self.args[0].unwrap_or(0);
                if matches!(kind, 0 | 1) && !self.o.no_title {
                    self.icon = text.clone();
                    self.actions.push(Action::Icon(text.clone()));
                }
                if matches!(kind, 0 | 2 | 21) && !self.o.no_title {
                    self.title = text.clone();
                    self.actions.push(Action::Title(text));
                } else if kind == 8 {
                    let uri = text.split_once(';').map_or("", |(_, uri)| uri);
                    self.link = 0;
                    if !uri.is_empty() {
                        let known = self.links.iter().rposition(|l| l == uri);
                        let at = known.unwrap_or_else(|| {
                            self.links.push(uri.into());
                            self.links.len() - 1
                        });
                        self.link = u16::try_from(at + 1).unwrap_or(0);
                        self.links.truncate(u16::MAX as usize);
                    }
                } else if matches!(kind, 4 | 10..=12) {
                    let index = match kind {
                        4 => self.args.get(1).copied().flatten().unwrap_or(0),
                        10 => FG,
                        11 => BG,
                        _ => CURSOR_BG,
                    };
                    if index >= 262 {
                        return;
                    }
                    if text == "?" {
                        let [r, g, b] = self.colour(index).map(|n| u32::from(n) * 0x101);
                        let name = match kind {
                            4 => format!("4;{index}"),
                            _ => kind.to_string(),
                        };
                        self.send(format!("\x1b]{name};rgb:{r:04x}/{g:04x}/{b:04x}\x07"));
                    } else if let Some(rgb) = parse_colour(&text) {
                        self.colours.retain(|(i, _)| *i != index);
                        self.colours.push((index, rgb));
                        self.actions.push(Action::Redraw);
                    }
                } else if matches!(kind, 104 | 110..=112) {
                    let index = match kind {
                        104 => text.parse().ok(),
                        110 => Some(FG),
                        111 => Some(BG),
                        _ => Some(CURSOR_BG),
                    };
                    self.colours.retain(|(i, _)| index.is_some_and(|n| n != *i));
                    self.actions.push(Action::Redraw);
                }
            }
            StringKind::Other => {}
        }
    }
    /// The real value of a colour, given by number or by its components.
    pub fn colour(&self, index: u32) -> [u8; 3] {
        if index & RGB != 0 {
            return [(index >> 16) as u8, (index >> 8) as u8, index as u8];
        }
        if let Some((_, rgb)) = self.colours.iter().find(|(i, _)| *i == index) {
            return *rgb;
        }
        let own = |i: usize| self.o.palette.get(i).copied().unwrap_or(PALETTE[i]);
        match index {
            0..=7 => own(6 + index as usize * 2),
            8..=15 => own(7 + (index as usize - 8) * 2),
            16..=231 => {
                let n = index - 16;
                let level = |n: u32| if n == 0 { 0 } else { (n * 40 + 55) as u8 };
                [level(n / 36), level(n / 6 % 6), level(n % 6)]
            }
            232..=255 => [((index - 232) * 10 + 8) as u8; 3],
            _ => own((index as usize - 256).min(5)),
        }
    }

    // ---------------------------------------------------------------- view
    pub fn scroll_view(&mut self, lines: i32) {
        self.view = (self.view + lines).clamp(-self.above(), 0);
    }
    pub fn scroll_to(&mut self, view: i32) {
        self.view = view.clamp(-self.above(), 0);
    }
    /// A key was pressed.
    pub fn key_event(&mut self) {
        self.bells.clear();
        self.overloaded = false;
        if self.o.scroll_key {
            self.view = 0;
        }
    }
    /// Where each visible column of a line takes its text from.
    pub fn visual_order(&self, line: &Line) -> Option<Vec<usize>> {
        if self.o.no_bidi {
            return None;
        }
        let chars: Vec<char> = line
            .cells
            .iter()
            .map(|c| if c.c == WIDE { ' ' } else { c.c })
            .collect();
        bidi::order(&chars)
    }

    /// The link at a place of the text: its limits and its address.
    pub fn link_at(&self, p: Pos) -> Option<(Pos, Pos, String)> {
        let mut top = p.y;
        while top > -self.above() && p.y - top < 30 && self.line(top - 1).wrapped {
            top -= 1;
        }
        let mut cells: Vec<(Pos, Cell)> = vec![];
        for y in top..self.rows {
            let line = self.line(y);
            let all = line.cells.iter().enumerate();
            cells.extend(all.map(|(x, c)| (Pos { y, x: x as i32 }, c.clone())));
            if !line.wrapped || y > p.y + 30 {
                break;
            }
        }
        let at = cells.iter().position(|(q, _)| *q == p)?;
        let limits = |from: usize, to: usize| {
            let end = cells[to - 1].0;
            (
                cells[from].0,
                Pos {
                    x: end.x + 1,
                    ..end
                },
            )
        };
        let link = cells[at].1.link;
        if link != 0 {
            let same = |c: &(Pos, Cell)| c.1.link == link;
            let from = at - cells[..at].iter().rev().take_while(|c| same(c)).count();
            let to = at + cells[at..].iter().take_while(|c| same(c)).count();
            let (a, b) = limits(from, to);
            return Some((a, b, self.links.get(link as usize - 1)?.clone()));
        }
        let ends = |c: char| c <= ' ' || c.is_whitespace() || "\"'<>`{}|\\^│".contains(c);
        let blank = |c: &(Pos, Cell)| c.1.c != WIDE && ends(c.1.c);
        let from = at - cells[..at].iter().rev().take_while(|c| !blank(c)).count();
        let to = at + cells[at..].iter().take_while(|c| !blank(c)).count();
        let word: Vec<char> = cells[from..to].iter().map(|c| c.1.c).collect();
        let start = (0..word.len()).find(|i| {
            ["https://", "http://", "ftp://"].iter().any(|scheme| {
                let n = scheme.len();
                word[*i..].len() > n && word[*i..].iter().take(n).copied().eq(scheme.chars())
            })
        })?;
        let mut end = word.len();
        while end > start {
            let c = word[end - 1];
            let count = |c: char| word[start..end].iter().filter(|x| **x == c).count();
            let loose = c == ')' && count(')') > count('(') || c == ']' && count(']') > count('[');
            if !loose && !".,;:!?".contains(c) {
                break;
            }
            end -= 1;
        }
        if !(from + start..from + end).contains(&at) {
            return None;
        }
        let (a, b) = limits(from + start, from + end);
        Some((
            a,
            b,
            word[start..end].iter().filter(|c| **c != WIDE).collect(),
        ))
    }

    // ---------------------------------------------------------------- selection
    pub fn deselect(&mut self) {
        self.selecting = Selecting::None;
        (self.start, self.end) = (Pos::default(), Pos::default());
    }
    pub fn has_selection(&self) -> bool {
        self.selecting == Selecting::Done && self.start != self.end
    }
    /// Drops the selection if the text under it changes.
    fn touch(&mut self, from: Pos, to: Pos) {
        if matches!(self.selecting, Selecting::None | Selecting::Ready) {
            return;
        }
        let hit = if self.rectangle {
            from.y <= self.end.y && to >= Pos { x: 0, ..self.start }
        } else {
            from < self.end && self.start < to
        };
        if hit {
            self.deselect();
        }
    }
    pub fn selected(&self, y: i32, x: i32) -> bool {
        if !matches!(self.selecting, Selecting::Dragging | Selecting::Done) {
            return false;
        }
        let p = Pos { y, x };
        if self.rectangle {
            (self.start.y..=self.end.y).contains(&y) && (self.start.x..self.end.x).contains(&x)
        } else {
            self.start <= p && p < self.end
        }
    }
    fn class(&self, c: char) -> u8 {
        match c as u32 {
            n @ 0..=255 => self.classes[n as usize],
            0x3041..=0x309f => 3,
            0x30a0..=0x30ff | 0xff66..=0xff9f => 4,
            0x3400..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x3ffff => 5,
            0xac00..=0xd7a3 => 6,
            _ if c.is_whitespace() => 0,
            _ if c.is_alphanumeric() => 2,
            _ => 1,
        }
    }
    fn class_at(&self, y: i32, x: i32) -> u8 {
        let line = self.line(y);
        let mut x = x as usize;
        if line.cells[x].c == WIDE && x > 0 {
            x -= 1;
        }
        self.class(line.cells[x].c)
    }
    fn next(&self, p: Pos) -> Pos {
        if p.x < self.cols {
            Pos { x: p.x + 1, ..p }
        } else {
            Pos { y: p.y + 1, x: 0 }
        }
    }
    fn before(&self, p: Pos) -> Pos {
        if p.x > 0 {
            Pos { x: p.x - 1, ..p }
        } else {
            Pos {
                y: p.y - 1,
                x: self.cols,
            }
        }
    }
    fn spread(&self, mut p: Pos, forward: bool) -> Pos {
        let last = self.cols - 1;
        p.x = p.x.min(last);
        match self.unit {
            Unit::Char => {
                let line = self.line(p.y);
                if !line.wrapped {
                    let used = line
                        .cells
                        .iter()
                        .rposition(|c| c.c != ' ' || c.marks.is_some())
                        .map_or(0, |n| n as i32 + 1)
                        .min(last);
                    if p.x >= used {
                        p.x = if forward { last } else { used };
                    }
                }
            }
            Unit::Word => {
                let class = self.class_at(p.y, p.x);
                loop {
                    let next = if forward {
                        if p.x < last {
                            Pos { x: p.x + 1, ..p }
                        } else if p.y + 1 < self.rows && self.line(p.y).wrapped {
                            Pos { y: p.y + 1, x: 0 }
                        } else {
                            break;
                        }
                    } else if p.x > 0 {
                        Pos { x: p.x - 1, ..p }
                    } else if p.y > -self.above() && self.line(p.y - 1).wrapped {
                        Pos {
                            y: p.y - 1,
                            x: last,
                        }
                    } else {
                        break;
                    };
                    if self.class_at(next.y, next.x) != class {
                        break;
                    }
                    p = next;
                }
            }
            Unit::Line => p.x = if forward { last } else { 0 },
        }
        p
    }
    fn spread_selection(&mut self) {
        if !self.rectangle {
            self.start = self.spread(self.start, false);
            let end = self.spread(self.before(self.end), true);
            self.end = self.next(end);
        }
    }
    /// Whether the program receives the mouse instead of the selection.
    pub fn raw_mouse(&self, shift: bool) -> bool {
        self.mouse_mode > 0 && !self.o.no_mouse && !(self.o.shift_override && shift)
    }
    pub fn wants_motion(&self) -> bool {
        self.mouse_mode == 3 && !self.o.no_mouse
    }
    /// Handles the mouse at a position of the window, in characters.
    pub fn mouse(&mut self, b: Button, role: Role, press: Press, x: i32, y: i32, m: Mods) {
        let raw = self.raw_mouse(m.shift);
        if press == Press::Move && !(raw && self.mouse_mode == 3) {
            return;
        }
        let (mut x, mut y) = (x, y);
        if y < 0 || y >= self.rows {
            if press == Press::Drag && !raw {
                self.scroll_view(if y < 0 { -1 } else { 1 });
            }
            y = y.clamp(0, self.rows - 1);
        }
        let rectangle = m.alt != (self.o.rect_select == 1);
        if x < 0 {
            if y > 0 && !raw && !rectangle {
                x = self.cols - 1;
                y -= 1;
            } else {
                x = 0;
            }
        }
        x = x.min(self.cols - 1);
        let line = self.line(y + self.view);
        if line.size != Size::Normal {
            x /= 2;
        }
        if let Some(order) = self.visual_order(&line) {
            x = order.get(x as usize).map_or(x, |n| *n as i32);
        }
        drop(line);
        let p = Pos {
            y: y + self.view,
            x,
        };
        if raw && !matches!(self.selecting, Selecting::Ready | Selecting::Dragging) {
            return self.report_mouse(b, press, x, y, m);
        }
        match (role, press) {
            (Role::Select, Press::Click) => {
                self.deselect();
                self.selecting = Selecting::Ready;
                self.rectangle = rectangle;
                self.anchor = p;
                self.unit = Unit::Char;
            }
            (Role::Select, Press::Double | Press::Triple) => {
                self.deselect();
                self.unit = if press == Press::Double {
                    Unit::Word
                } else {
                    Unit::Line
                };
                self.rectangle = rectangle;
                self.selecting = Selecting::Dragging;
                self.anchor = p;
                self.start = p;
                self.end = self.next(p);
                self.spread_selection();
            }
            (Role::Select | Role::Extend, Press::Release) => {
                if self.selecting == Selecting::Dragging {
                    self.selecting = Selecting::Done;
                    self.actions.push(Action::Selected);
                } else {
                    self.selecting = Selecting::None;
                }
            }
            (Role::Select, Press::Drag) | (Role::Extend, _) => self.extend(press, p, rectangle),
            (Role::Paste, Press::Click | Press::Double | Press::Triple) => {
                self.actions.push(Action::Paste)
            }
            _ => {}
        }
    }
    fn extend(&mut self, press: Press, p: Pos, rectangle: bool) {
        let idle = matches!(self.selecting, Selecting::None | Selecting::Done);
        if press == Press::Drag && idle || self.selecting == Selecting::Ready && self.anchor == p {
            return;
        }
        if self.selecting == Selecting::None {
            self.rectangle = rectangle;
            self.anchor = p;
            self.unit = Unit::Char;
        }
        if self.selecting == Selecting::Done {
            // Move the end that is closer to the pointer
            let (a, z) = (self.start, self.end);
            if self.rectangle {
                self.anchor = Pos {
                    x: if 2 * p.x < a.x + z.x { z.x - 1 } else { a.x },
                    y: if 2 * p.y < a.y + z.y { z.y } else { a.y },
                };
            } else {
                let linear = |p: Pos| i64::from(p.y) * i64::from(self.cols + 1) + i64::from(p.x);
                self.anchor = if linear(p) - linear(a) < (linear(z) - linear(a)) / 2 {
                    self.before(z)
                } else {
                    a
                };
            }
        }
        self.selecting = Selecting::Dragging;
        let a = self.anchor;
        if self.rectangle {
            self.start = Pos {
                x: a.x.min(p.x),
                y: a.y.min(p.y),
            };
            self.end = Pos {
                x: a.x.max(p.x) + 1,
                y: a.y.max(p.y),
            };
        } else {
            (self.start, self.end) = if p < a {
                (p, self.next(a))
            } else {
                (a, self.next(p))
            };
        }
        self.spread_selection();
    }
    fn report_mouse(&mut self, b: Button, press: Press, x: i32, y: i32, m: Mods) {
        let mut code = match b {
            Button::Left => 0,
            Button::Middle => 1,
            Button::Right => 2,
            Button::None => 3,
            Button::WheelUp => 64,
            Button::WheelDown => 65,
            Button::WheelLeft => 66,
            Button::WheelRight => 67,
        };
        let at = Pos { x, y };
        match press {
            _ if code >= 64 => {
                if press != Press::Click {
                    return;
                }
            }
            Press::Drag => {
                if self.mouse_mode == 1 || at == self.mouse_at {
                    return;
                }
                code += 32;
            }
            Press::Move => {
                if at == self.mouse_at {
                    return;
                }
                code += 32;
            }
            Press::Release => {
                if !self.mouse_sgr {
                    code = 3;
                }
                self.mouse_down = Button::None;
            }
            _ => {
                if self.mouse_down == b {
                    return;
                }
                self.mouse_down = b;
            }
        }
        self.mouse_at = at;
        code += m.shift as i32 * 4 + m.ctrl as i32 * 16;
        let (x, y) = (x + 1, y + 1);
        if self.mouse_sgr {
            let end = if press == Press::Release { 'm' } else { 'M' };
            self.send(format!("\x1b[<{code};{x};{y}{end}"));
        } else if self.mouse_urxvt {
            self.send(format!("\x1b[{};{x};{y}M", code + 32));
        } else if x <= 223 && y <= 223 {
            let bytes = [code + 32, x + 32, y + 32].map(|n| n as u8);
            self.send([&b"\x1b[M"[..], &bytes].concat());
        }
    }
    /// The selected cells, line by line, and whether each line goes on in the next.
    pub fn selection(&self) -> Vec<(Vec<Cell>, bool)> {
        let mut out = vec![];
        if self.start == self.end {
            return out;
        }
        let mut end = self.end;
        if !self.rectangle && end.x == 0 {
            end = self.before(end);
        }
        for y in self.start.y..=end.y {
            let line = self.line(y);
            let from = if self.rectangle || y == self.start.y {
                self.start.x
            } else {
                0
            };
            let to = if self.rectangle || y == end.y {
                end.x
            } else {
                self.cols
            };
            let whole = to >= self.cols;
            let mut to = to.min(self.cols) as usize;
            let from = (from as usize).min(to);
            if whole && line.short {
                to = to.saturating_sub(1).max(from);
            }
            let mut cells = line.cells[from..to].to_vec();
            let wraps = !self.rectangle && whole && line.wrapped;
            // The unused end of a line is not text
            if self.rectangle || whole && !line.wrapped {
                while cells
                    .last()
                    .is_some_and(|c| c.c == ' ' && c.marks.is_none())
                {
                    cells.pop();
                }
            }
            let last = y == end.y && !whole;
            out.push((cells, wraps || last && !self.rectangle));
        }
        out
    }
    pub fn plain_text(&self, lines: &[(Vec<Cell>, bool)]) -> String {
        let mut out = String::new();
        for (i, (cells, wraps)) in lines.iter().enumerate() {
            for cell in cells.iter().filter(|c| c.c != WIDE) {
                let mut c = cell.c;
                if self.o.copy_lqqqk
                    && let Some(plain) = ('`'..='~').find(|p| line_drawing(*p) == c && c != ' ')
                {
                    c = plain;
                }
                out.push(c);
                if let Some(marks) = &cell.marks {
                    out.push_str(marks);
                }
            }
            if !wraps && (i + 1 < lines.len() || !self.rectangle) {
                out.push_str("\r\n");
            }
        }
        out
    }
    /// Selects everything, including the scrollback.
    pub fn select_all(&mut self) {
        self.rectangle = false;
        self.unit = Unit::Char;
        self.start = Pos {
            y: -self.above(),
            x: 0,
        };
        let last = self.used(&self.lines).max(self.s.at.y + 1);
        self.end = Pos {
            y: last - 1,
            x: self.cols,
        };
        self.selecting = Selecting::Done;
    }

    // ---------------------------------------------------------------- keyboard
    /// Converts typed or pasted text to the character set of the server.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        if self.utf() {
            text.into()
        } else {
            self.charset.encode(text)
        }
    }
    /// Prepares pasted text, one piece per line.
    pub fn paste(&self, text: &str) -> Vec<u8> {
        let bracketed = self.bracketed && !self.o.no_bracketed;
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let clean: String = text
            .chars()
            .filter(|c| {
                let control = c.is_control();
                !control || self.o.paste_controls || matches!(c, '\r' | '\t' | '\u{8}')
            })
            .collect();
        let mut out = self.encode(&clean);
        if bracketed {
            // The end mark inside the text would let it act as typed input
            let end = b"\x1b[201~";
            while let Some(at) = out.windows(end.len()).position(|w| w == end) {
                out.drain(at..at + end.len());
            }
            out = [&b"\x1b[200~"[..], &out, end].concat();
        }
        out
    }
    pub fn arrow(&self, key: char, m: Mods) -> Code {
        if self.vt52 {
            return (format!("\x1b{key}").into(), false);
        }
        let mut application = self.app_cursor && !self.o.no_app_cursor;
        let mut bitmap = 0;
        if self.o.sharrow == 0 {
            application ^= m.ctrl;
        } else {
            bitmap = m.bitmap();
        }
        let text = if application {
            format!("\x1bO{key}")
        } else if bitmap != 0 {
            format!("\x1b[1;{bitmap}{key}")
        } else {
            format!("\x1b[{key}")
        };
        (text.into(), self.o.sharrow == 1 && m.alt)
    }
    pub fn function(&self, number: usize, m: Mods) -> Code {
        const CODES: [u8; 21] = [
            0, 11, 12, 13, 14, 15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33, 34,
        ];
        let kind = self.o.fkeys;
        let mut index = number.clamp(1, 20);
        if kind != 6 && kind != 5 && m.shift && index <= 10 {
            index += 10;
        }
        let code = CODES[index];
        let bitmap = if kind == 6 { m.bitmap() } else { 0 };
        let letter = |base: u8| (base + code - 11) as char;
        let text = if kind == 5 {
            let mut at = if number <= 12 { number - 1 } else { 0 };
            at += m.shift as usize * 12 + m.ctrl as usize * 24;
            let codes = b"MNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz@[\\]^_`{";
            format!("\x1b[{}", codes[at] as char)
        } else if (self.vt52 || kind == 4) && (11..=24).contains(&code) {
            let skipped = (code > 15) as u8 + (code > 21) as u8;
            let key = (code + b'P' - 11 - skipped) as char;
            if self.vt52 {
                format!("\x1b{key}")
            } else {
                format!("\x1bO{key}")
            }
        } else if kind == 1 && code <= 15 {
            format!("\x1b[[{}", letter(b'A'))
        } else if matches!(kind, 2 | 6) && code <= 14 {
            if bitmap != 0 {
                format!("\x1b[1;{bitmap}{}", letter(b'P'))
            } else {
                format!("\x1bO{}", letter(b'P'))
            }
        } else if bitmap != 0 {
            format!("\x1b[{code};{bitmap}~")
        } else {
            format!("\x1b[{code}~")
        };
        (text.into(), kind == 6 && m.alt)
    }
    pub fn editing(&self, key: Edit, m: Mods) -> Code {
        let kind = self.o.fkeys;
        let mut code = key as usize;
        if kind == 3 {
            code = [0, 2, 1, 4, 5, 3, 6][code];
        }
        let bitmap = if kind == 6 { m.bitmap() } else { 0 };
        let text = if self.vt52 {
            format!("\x1b{}", b" HLMEIG"[code] as char)
        } else if kind == 5 {
            if code == 3 {
                "\x7f".into()
            } else {
                format!("\x1b[{}", b"HL.FIG"[code - 1] as char)
            }
        } else if self.o.home_end == 1 && matches!(code, 1 | 4) {
            if code == 1 { "\x1b[H" } else { "\x1bOw" }.into()
        } else if bitmap != 0 {
            format!("\x1b[{code};{bitmap}~")
        } else {
            format!("\x1b[{code}~")
        };
        (text.into(), kind == 6 && m.alt)
    }
    /// Special codes of the numeric keypad. `G` is Num Lock. `None` types the
    /// ordinary character.
    pub fn keypad(&self, key: char, m: Mods) -> Option<Vec<u8>> {
        let application = self.app_keypad && !self.o.no_app_keypad;
        if self.nethack && ('1'..='9').contains(&key) {
            let mut c = b"bjnh.lyku"[key as usize - '1' as usize];
            if c != b'.' {
                if m.ctrl {
                    c &= 31;
                } else if m.shift {
                    c = c.to_ascii_uppercase();
                }
            }
            return Some(vec![c]);
        }
        let kind = self.o.fkeys;
        let mut code = None;
        if kind == 3 || kind <= 1 && application {
            code = match key {
                'G' => Some('P'),
                '/' => Some('Q'),
                '*' => Some('R'),
                '-' => Some('S'),
                _ => None,
            };
        }
        if application {
            let xterm = kind == 2;
            code = match key {
                '0'..='9' => Some((b'p' + key as u8 - b'0') as char),
                '.' => Some('n'),
                '\r' => Some('M'),
                '+' => Some(match (xterm, m.shift) {
                    (true, true) => 'l',
                    (true, false) => 'k',
                    (false, true) => 'm',
                    (false, false) => 'l',
                }),
                '/' if xterm => Some('o'),
                '*' if xterm => Some('j'),
                '-' if xterm => Some('m'),
                _ => code,
            };
        }
        let code = code?;
        Some(
            match (self.vt52, code) {
                (true, 'P'..='S') => format!("\x1b{code}"),
                (true, _) => format!("\x1b?{code}"),
                _ => format!("\x1bO{code}"),
            }
            .into(),
        )
    }
    pub fn vt52(&self) -> bool {
        self.vt52
    }
    pub fn application_keypad(&self) -> bool {
        self.app_keypad && !self.o.no_app_keypad
    }
    pub fn toggle_keypad(&mut self) {
        self.app_keypad = !self.app_keypad;
    }
    pub fn nethack(&self) -> bool {
        self.nethack
    }
    /// Text of the visible screen, for tests and for reading it aloud.
    pub fn screen_text(&self) -> String {
        let mut out = String::new();
        for line in &self.lines {
            let mut text = String::new();
            for cell in line.cells.iter().filter(|c| c.c != WIDE) {
                text.push(cell.c);
                text += cell.marks.as_deref().map_or("", String::as_str);
            }
            out += text.trim_end();
            out.push('\n');
        }
        out.trim_end().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn terminal(cols: u16, rows: u16) -> Terminal {
        Terminal::new(&Options::default(), cols, rows)
    }
    fn sent(t: &mut Terminal) -> String {
        t.actions
            .drain(..)
            .filter_map(|a| match a {
                Action::Send(d) => Some(String::from_utf8_lossy(&d).into_owned()),
                _ => None,
            })
            .collect()
    }
    /// The same data through another emulator gives the same screen.
    #[test]
    fn agrees_with_vt100_crate() {
        let samples: &[&[u8]] = &[
            b"hello\r\nworld\x1b[1;1HJ",
            b"\x1b[2J\x1b[5;5Habc\x1b[1K\x1b[3Cxyz\x1b[D\x1b[K!",
            b"0123456789abcdefghijklmnopqrstuvwxyz\x1b[A\x1b[4@\x1b[3P",
            b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\x1b[2;4r\x1b[4;1H\n\nin\x1bM\x1bMx",
            b"\x1b[?1049halt screen\x1b[?1049lback",
            b"a\tb\tc*\x1b[2;1H\x1b[2Lz\x1b[M",
            "áé漢字x\r\n\x1b[31mred\x1b[0m".as_bytes(),
            b"line\x1b7\x1b[4;4Hthere\x1b8+\x1b[3X",
            b"\x1b[?6h\x1b[2;5r\x1b[1;1Htop\x1b[9;1Hbottom\x1b[?6l\x1b[1;1Hx",
        ];
        for data in samples {
            let mut t = terminal(20, 6);
            t.feed(data);
            let mut other = vt100::Parser::new(6, 20, 0);
            other.process(data);
            let expected = other.screen().contents();
            let text = String::from_utf8_lossy(data).into_owned();
            // That crate joins wrapped lines, so compare without breaks
            let flat = |s: &str| s.replace('\n', "").trim_end().to_string();
            assert_eq!(flat(&t.screen_text()), flat(&expected), "{text:?}");
            let (row, col) = other.screen().cursor_position();
            let (at, pending) = t.cursor();
            assert_eq!(
                (at.y, at.x + pending as i32),
                (row.into(), col.into()),
                "{text:?}"
            );
        }
    }
    #[test]
    fn back_tab() {
        // The vt100 crate ignores this sequence
        let mut t = terminal(20, 2);
        t.feed(b"a\tb\tc\x1b[Z*\x1b[2Z+");
        assert_eq!(t.screen_text(), "a       +       *");
    }
    #[test]
    fn never_panics() {
        // Every pair and many mixtures of the interesting bytes
        let bytes = b"\x1b[]P#(%?;=>\"*$0123456789ABCDEFGHIJKLMSTXYZ@abcdefghijlmnrstuwx|\x07\x08\t\n\r\x7f\x9b\xc3\xa9\xe6\xbc\xa2\xff ";
        let mut seed = 1u32;
        for size in [(1, 1), (2, 2), (5, 3), (80, 24)] {
            let mut t = terminal(size.0, size.1);
            for i in 0..60000 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                t.feed(&[bytes[(seed >> 16) as usize % bytes.len()]]);
                if i % 997 == 0 {
                    let n = seed >> 8;
                    t.resize((n % 90 + 1) as u16, (n / 90 % 30 + 1) as u16);
                }
                if i % 501 == 0 {
                    let (x, y) = ((seed % 90) as i32 - 5, (seed / 90 % 30) as i32 - 3);
                    let m = Mods::default();
                    t.mouse(Button::Left, Role::Select, Press::Double, x, y, m);
                    t.mouse(Button::Left, Role::Select, Press::Drag, y, x, m);
                    t.mouse(Button::Left, Role::Select, Press::Release, y, x, m);
                    let lines = t.selection();
                    t.plain_text(&lines);
                }
                for y in -t.above()..t.rows.min(1) {
                    assert_eq!(t.line(y).cells.len(), t.cols as usize);
                    if i % 200 != 0 {
                        break;
                    }
                }
                t.actions.clear();
            }
        }
    }
    #[test]
    fn answers() {
        let mut t = terminal(80, 24);
        t.feed(b"\x1b[c\x1b[3;4H\x1b[6n\x1b[5n\x1b[18t\x05\x1b[>c");
        assert_eq!(
            sent(&mut t),
            "\x1b[?6c\x1b[3;4R\x1b[0n\x1b[8;24;80trs-putty\x1b[>0;136;0c"
        );
        t.feed(b"\x1b]0;my title\x07\x1b]2;other\x1b\\\x1b[21t");
        assert!(t.actions.contains(&Action::Title("my title".into())));
        assert!(t.actions.contains(&Action::Title("other".into())));
        assert_eq!(sent(&mut t), "\x1b]l\x1b\\");
        t.feed(b"\x1b]4;1;?\x07");
        assert_eq!(sent(&mut t), "\x1b]4;1;rgb:c5c5/0f0f/1f1f\x07");
        t.feed(b"\x1b]P1ff8000\x1b]4;1;?\x07");
        assert_eq!(sent(&mut t), "\x1b]4;1;rgb:ffff/8080/0000\x07");
    }
    #[test]
    fn line_drawing_and_character_sets() {
        let mut o = Options {
            charset: "ISO-8859-1".into(),
            ..Default::default()
        };
        let mut t = Terminal::new(&o, 20, 3);
        t.feed(b"\x1b(0lqk\x1b(B\xf1\r\n\x0e\x1b)0x\x0fx\r\n\x1b%G\xc3\xb1");
        assert_eq!(t.screen_text(), "┌─┐ñ\n│x\nñ");
        o.line_draw = 1;
        let mut t = Terminal::new(&o, 20, 3);
        t.feed(b"\x1b(0lqkx");
        assert_eq!(t.screen_text(), "+-+|");
        // UTF-8 ignores the switch unless it is asked for
        let mut t = terminal(20, 3);
        t.feed(b"\x1b(0lq");
        assert_eq!(t.screen_text(), "lq");
        o = Options {
            utf8_line_draw: true,
            ..Default::default()
        };
        let mut t = Terminal::new(&o, 20, 3);
        t.feed(b"\x1b(0lq");
        assert_eq!(t.screen_text(), "┌─");
    }
    #[test]
    fn scrollback_and_resize() {
        let mut t = terminal(10, 3);
        t.feed(b"a\r\nb\r\nc\r\nd\r\ne");
        assert_eq!((t.above(), t.screen_text().as_str()), (2, "c\nd\ne"));
        assert_eq!(t.line(-2).cells[0].c, 'a');
        t.resize(10, 5);
        assert_eq!((t.above(), t.screen_text().as_str()), (0, "a\nb\nc\nd\ne"));
        t.resize(10, 2);
        assert_eq!((t.above(), t.screen_text().as_str()), (3, "d\ne"));
        // Clearing keeps the text in the scrollback
        t.feed(b"\x1b[2J");
        assert_eq!(t.above(), 5);
        t.scroll_view(-4);
        assert_eq!(t.view, -4);
        t.feed(b"x");
        assert_eq!(t.view, 0);
        t.feed(b"\x1b[3J");
        assert_eq!(t.above(), 0);
    }
    #[test]
    fn selection_and_copy() {
        let mut t = terminal(12, 4);
        t.feed("one two/three\r\nsecond  \r\n漢字 end".as_bytes());
        let m = Mods::default();
        let copy = |t: &Terminal| t.plain_text(&t.selection());
        t.mouse(Button::Left, Role::Select, Press::Double, 5, 0, m);
        t.mouse(Button::Left, Role::Select, Press::Release, 5, 0, m);
        assert_eq!(copy(&t), "two/three");
        assert!(t.actions.contains(&Action::Selected));
        t.mouse(Button::Left, Role::Select, Press::Click, 0, 1, m);
        t.mouse(Button::Left, Role::Select, Press::Drag, 3, 2, m);
        t.mouse(Button::Left, Role::Select, Press::Release, 3, 2, m);
        assert_eq!(copy(&t), "e\r\nseco");
        let alt = Mods { alt: true, ..m };
        t.mouse(Button::Left, Role::Select, Press::Click, 1, 2, alt);
        t.mouse(Button::Left, Role::Select, Press::Drag, 2, 3, alt);
        t.mouse(Button::Left, Role::Select, Press::Release, 2, 3, alt);
        assert_eq!(copy(&t), "ec\r\n字");
        t.mouse(Button::Left, Role::Select, Press::Triple, 1, 2, m);
        t.mouse(Button::Left, Role::Select, Press::Release, 1, 2, m);
        assert_eq!(copy(&t), "second\r\n");
        // New output over the selection removes it
        t.feed(b"\x1b[3;3Hx");
        assert!(!t.has_selection());
        t.select_all();
        assert!(copy(&t).starts_with("one two/three\r\nsexond"));
    }
    #[test]
    fn mouse_reports() {
        let mut t = terminal(80, 24);
        let m = Mods::default();
        t.feed(b"\x1b[?1000h");
        t.mouse(Button::Left, Role::Select, Press::Click, 1, 2, m);
        t.mouse(Button::Left, Role::Select, Press::Release, 1, 2, m);
        assert_eq!(sent(&mut t), "\x1b[M \"#\x1b[M#\"#");
        t.feed(b"\x1b[?1002h\x1b[?1006h");
        let c = Mods { ctrl: true, ..m };
        t.mouse(Button::Right, Role::Paste, Press::Click, 0, 0, c);
        t.mouse(Button::Right, Role::Paste, Press::Drag, 1, 0, m);
        t.mouse(Button::Right, Role::Paste, Press::Release, 1, 0, m);
        t.mouse(Button::WheelUp, Role::None, Press::Click, 1, 0, m);
        assert_eq!(
            sent(&mut t),
            "\x1b[<18;1;1M\x1b[<34;2;1M\x1b[<2;2;1m\x1b[<64;2;1M"
        );
        // Shift selects even so
        let s = Mods { shift: true, ..m };
        t.mouse(Button::Left, Role::Select, Press::Click, 1, 2, s);
        assert_eq!(sent(&mut t), "");
    }
    #[test]
    fn keys() {
        let mut t = terminal(80, 24);
        let m = Mods::default();
        let ctrl = Mods { ctrl: true, ..m };
        let shift = Mods { shift: true, ..m };
        let text = |c: Code| String::from_utf8(c.0).unwrap();
        assert_eq!(text(t.arrow('A', m)), "\x1b[A");
        assert_eq!(text(t.arrow('A', ctrl)), "\x1bOA");
        t.feed(b"\x1b[?1h\x1b=");
        assert_eq!(text(t.arrow('A', m)), "\x1bOA");
        assert_eq!(text(t.function(1, m)), "\x1b[11~");
        assert_eq!(text(t.function(1, shift)), "\x1b[23~");
        assert_eq!(text(t.editing(Edit::Home, m)), "\x1b[1~");
        assert_eq!(t.keypad('5', m).unwrap(), b"\x1bOu");
        assert_eq!(t.keypad('G', m).unwrap(), b"\x1bOP");
        let mut o = Options {
            fkeys: 6,
            sharrow: 1,
            home_end: 1,
            keypad: 2,
            ..Default::default()
        };
        t = Terminal::new(&o, 80, 24);
        assert_eq!(text(t.function(1, shift)), "\x1b[1;2P");
        assert_eq!(text(t.function(5, ctrl)), "\x1b[15;5~");
        assert_eq!(text(t.arrow('D', ctrl)), "\x1b[1;5D");
        assert_eq!(text(t.editing(Edit::End, m)), "\x1bOw");
        assert_eq!(t.keypad('7', shift).unwrap(), b"Y");
        o.fkeys = 1;
        t.configure(&o);
        assert_eq!(text(t.function(3, m)), "\x1b[[C");
        o.fkeys = 5;
        t.configure(&o);
        assert_eq!(text(t.function(2, shift)), "\x1b[Z");
        o.fkeys = 4;
        t.configure(&o);
        assert_eq!(text(t.function(6, m)), "\x1bOU");
    }
    #[test]
    fn pasting() {
        let mut t = terminal(80, 24);
        assert_eq!(t.paste("a\r\nb\nc\x1b[A\x03"), b"a\rb\rc[A");
        t.feed(b"\x1b[?2004h");
        assert_eq!(t.paste("x\x1b[201~y"), b"\x1b[200~x[201~y\x1b[201~");
        let mut o = t.options().clone();
        o.paste_controls = true;
        t.configure(&o);
        assert_eq!(t.paste("x\x1b[201~y"), b"\x1b[200~xy\x1b[201~");
    }
    #[test]
    fn printing_and_bells() {
        let mut o = Options {
            printer: "Some printer".into(),
            ..Default::default()
        };
        let mut t = Terminal::new(&o, 20, 3);
        t.feed(b"a\x1b[5iprinted\r\n\x1b[4ib");
        assert_eq!(t.screen_text(), "ab");
        assert!(t.actions.contains(&Action::Print(b"printed\r\n".to_vec())));
        t.actions.clear();
        t.feed(&[7; 20]);
        assert_eq!(t.actions.len(), 4);
        o.bell_overload = false;
        t.configure(&o);
        t.actions.clear();
        t.feed(&[7; 20]);
        assert_eq!(t.actions.len(), 20);
    }
    #[test]
    fn vt52_mode() {
        let mut t = terminal(20, 4);
        t.feed(b"\x1b[?2l\x1bY\"%ok\x1bH*\x1bZ\x1b<\x1b[2;2H+");
        assert_eq!(t.screen_text(), "*\n +\n     ok");
        assert_eq!(sent(&mut t), "\x1b/Z");
    }
    #[test]
    fn symbols_of_several_characters() {
        // Text, columns that it takes
        for (text, width) in [
            ("👨‍👩‍👧‍👦", 2),
            ("👍🏽", 2),
            ("🇨🇱", 2),
            ("❤️", 2),
            ("1️⃣", 2),
            ("🏳️‍🌈", 2),
            ("é", 1),
            ("e\u{301}", 1),
            ("世", 2),
            ("ก็", 1),
            ("क्ष", 2),
            ("한", 2),
        ] {
            let mut t = terminal(20, 2);
            t.feed(text.as_bytes());
            assert_eq!(t.cursor().0.x, width, "{text}");
            t.feed(b"|");
            assert_eq!(t.screen_text(), format!("{text}|"));
            t.select_all();
            assert!(
                t.plain_text(&t.selection())
                    .starts_with(&format!("{text}|"))
            );
        }
        let mut t = terminal(20, 2);
        t.feed("🇨🇱🇪🇸x\x08\x08\x08🇫🇷".as_bytes());
        assert_eq!(t.screen_text(), "🇨🇱🇫🇷x");
    }
    #[test]
    fn reflow() {
        let mut t = terminal(10, 4);
        t.feed("uno\r\nabcdefghijklmnop漢字\r\n$ ".as_bytes());
        for (cols, rows) in [(6, 4), (3, 2), (40, 6), (7, 3), (10, 4)] {
            t.resize(cols, rows);
        }
        t.scroll_to(i32::MIN);
        assert_eq!(t.above(), 0);
        assert_eq!(t.screen_text(), "uno\nabcdefghij\nklmnop漢字\n$");
        assert_eq!(t.cursor().0, Pos { y: 3, x: 2 });
    }
    #[test]
    fn modern_attributes() {
        let mut t = terminal(20, 2);
        t.feed(b"\x1b[3;4:3;58:2::1:2:3;38:5:9mA\x1b[4:0;23;59;48;2;4;5;6;53mB\x1b[0mC");
        let cells = t.line(0).cells.clone();
        assert_eq!(cells[0].flags, ITALIC | UNDERLINE | 2 << LINE_SHIFT);
        assert_eq!((cells[0].line, cells[0].fg), (RGB | 0x10203, 9));
        assert_eq!((cells[1].flags, cells[1].line), (OVERLINE, SAME));
        assert_eq!(cells[1].bg, RGB | 0x40506);
        assert_eq!((cells[2].flags, cells[2].fg, cells[2].bg), (0, FG, BG));
        t.feed(b"\x1b]11;?\x07\x1b]11;#102030\x07\x1b]11;?\x07\x1b[?2026$p\x1b[?77$p");
        assert_eq!(
            sent(&mut t),
            "\x1b]11;rgb:0c0c/0c0c/0c0c\x07\x1b]11;rgb:1010/2020/3030\x07\x1b[?2026;2$y\x1b[?77;0$y"
        );
    }
    #[test]
    fn links() {
        let mut t = terminal(20, 4);
        t.feed(b"(see https://a.example/x_(y)). \x1b]8;id=1;https://b.example\x1b\\here\x1b]8;;\x1b\\!");
        let at = |y, x| t.link_at(Pos { y, x }).map(|l| l.2);
        assert_eq!(at(0, 8).as_deref(), Some("https://a.example/x_(y)"));
        assert_eq!(at(1, 3).as_deref(), Some("https://a.example/x_(y)"));
        assert_eq!(at(0, 2), None);
        assert_eq!(at(1, 12).as_deref(), Some("https://b.example"));
        assert_eq!(at(1, 15), None);
    }
}
