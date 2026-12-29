//! Right-to-left text and the shapes of Arabic letters.
use unicode_bidi::{BidiInfo, Level};

fn needs_bidi(c: char) -> bool {
    matches!(c as u32, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfefc | 0x10800..=0x10fff | 0x1e800..=0x1efff)
}
/// Where each column of the screen takes its cell from. `None` when the line
/// is entirely left to right.
pub fn order(line: &[char]) -> Option<Vec<usize>> {
    if !line.iter().any(|c| needs_bidi(*c)) {
        return None;
    }
    let text: String = line.iter().collect();
    let info = BidiInfo::new(&text, None);
    // One level per cell instead of one per byte
    let mut levels = Vec::with_capacity(line.len());
    let mut at = 0;
    for c in line {
        levels.push(info.levels.get(at).copied().unwrap_or(Level::ltr()));
        at += c.len_utf8();
    }
    Some(BidiInfo::reorder_visual(&levels))
}

/// First presentation form and whether the letter joins on both sides.
fn forms(c: char) -> Option<(u32, bool)> {
    const JOIN: [(u32, bool); 42] = {
        const N: (u32, bool) = (0, false);
        [
            (0xfe80, false), // 0621, which never joins
            (0xfe81, false),
            (0xfe83, false),
            (0xfe85, false),
            (0xfe87, false),
            (0xfe89, true),
            (0xfe8d, false),
            (0xfe8f, true),
            (0xfe93, false),
            (0xfe95, true),
            (0xfe99, true),
            (0xfe9d, true),
            (0xfea1, true),
            (0xfea5, true),
            (0xfea9, false),
            (0xfeab, false),
            (0xfead, false),
            (0xfeaf, false),
            (0xfeb1, true),
            (0xfeb5, true),
            (0xfeb9, true),
            (0xfebd, true),
            (0xfec1, true),
            (0xfec5, true),
            (0xfec9, true),
            (0xfecd, true), // 063a
            N,
            N,
            N,
            N,
            N,
            (0x640, true),
            (0xfed1, true),
            (0xfed5, true),
            (0xfed9, true),
            (0xfedd, true),
            (0xfee1, true),
            (0xfee5, true),
            (0xfee9, true),
            (0xfeed, false),
            (0xfeef, false),
            (0xfef1, true), // 064a
        ]
    };
    let at = (c as u32).checked_sub(0x621)? as usize;
    JOIN.get(at).copied().filter(|(first, _)| *first != 0)
}
/// Whether two letters, in the order in which they are read, touch each other.
pub fn joins(first: char, second: char) -> bool {
    forms(first).is_some_and(|(_, both)| both) && forms(second).is_some_and(|(n, _)| n != 0xfe80)
}
/// Replaces Arabic letters by their joined shapes, in logical order. A ligature
/// leaves a space in its second cell.
pub fn shape(line: &mut [char]) {
    let old = line.to_vec();
    // A letter reaches forward if it joins on both sides, and backward unless it is a hamza
    let forward = |c: char| forms(c).is_some_and(|(_, both)| both);
    let backward = |c: char| forms(c).is_some_and(|(first, _)| first != 0xfe80);
    let mut i = 0;
    while i < old.len() {
        let Some((first, both)) = forms(old[i]) else {
            i += 1;
            continue;
        };
        let before = i > 0 && forward(old[i - 1]) && first != 0xfe80;
        let next = old.get(i + 1).copied().unwrap_or(' ');
        let ligature = match next {
            _ if old[i] != '\u{644}' => 0,
            '\u{622}' => 0xfef5,
            '\u{623}' => 0xfef7,
            '\u{625}' => 0xfef9,
            '\u{627}' => 0xfefb,
            _ => 0,
        };
        if ligature != 0 {
            line[i] = char::from_u32(ligature + before as u32).unwrap();
            line[i + 1] = ' ';
            i += 2;
            continue;
        }
        if first != 0x640 {
            let after = both && backward(next);
            let form = match (before, after) {
                (false, false) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (true, true) => 3,
            };
            line[i] = char::from_u32(first + form).unwrap();
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hebrew_is_reversed() {
        let line: Vec<char> = "ab אבג 12".chars().collect();
        let order = order(&line).unwrap();
        let shown: String = order.iter().map(|i| line[*i]).collect();
        assert_eq!(shown, "ab 12 גבא");
        assert!(super::order(&['a', 'b']).is_none());
    }
    #[test]
    fn arabic_letters_join() {
        // seen, lam + alef, meem: the usual greeting
        let mut line: Vec<char> = "سلام".chars().collect();
        shape(&mut line);
        assert_eq!(line, ['\u{feb3}', '\u{fefc}', ' ', '\u{fee1}']);
    }
}
