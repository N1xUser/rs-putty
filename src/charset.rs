//! Character sets of the remote side.
use crate::wide;
use Kind::*;
use windows_sys::Win32::Globalization::*;

#[derive(Clone, Copy)]
enum Kind {
    Utf8,
    /// A code page of Windows.
    Page(u32),
    /// The last characters of the set; the ones before them are ASCII and controls.
    Table(&'static str),
}
#[rustfmt::skip]
const ISO_8859_1: &str = "\u{a0}¡¢£¤¥¦§¨©ª«¬\u{ad}®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞßàáâãäåæçèéêëìíîïðñòóôõö÷øùúûüýþÿ";
#[rustfmt::skip]
const ISO_8859_2: &str = "\u{a0}Ą˘Ł¤ĽŚ§¨ŠŞŤŹ\u{ad}ŽŻ°ą˛ł´ľśˇ¸šşťź˝žżŔÁÂĂÄĹĆÇČÉĘËĚÍÎĎĐŃŇÓÔŐÖ×ŘŮÚŰÜÝŢßŕáâăäĺćçčéęëěíîďđńňóôőö÷řůúűüýţ˙";
#[rustfmt::skip]
const ISO_8859_3: &str = "\u{a0}Ħ˘£¤�Ĥ§¨İŞĞĴ\u{ad}�Ż°ħ²³´µĥ·¸ışğĵ½�żÀÁÂ�ÄĊĈÇÈÉÊËÌÍÎÏ�ÑÒÓÔĠÖ×ĜÙÚÛÜŬŜßàáâ�äċĉçèéêëìíîï�ñòóôġö÷ĝùúûüŭŝ˙";
#[rustfmt::skip]
const ISO_8859_4: &str = "\u{a0}ĄĸŖ¤ĨĻ§¨ŠĒĢŦ\u{ad}Ž¯°ą˛ŗ´ĩļˇ¸šēģŧŊžŋĀÁÂÃÄÅÆĮČÉĘËĖÍÎĪĐŅŌĶÔÕÖ×ØŲÚÛÜŨŪßāáâãäåæįčéęëėíîīđņōķôõö÷øųúûüũū˙";
#[rustfmt::skip]
const ISO_8859_5: &str = "\u{a0}ЁЂЃЄЅІЇЈЉЊЋЌ\u{ad}ЎЏАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмнопрстуфхцчшщъыьэюя№ёђѓєѕіїјљњћќ§ўџ";
#[rustfmt::skip]
const ISO_8859_6: &str = "\u{a0}���¤�������\u{60c}\u{ad}�������������\u{61b}���\u{61f}�\u{621}\u{622}\u{623}\u{624}\u{625}\u{626}\u{627}\u{628}\u{629}\u{62a}\u{62b}\u{62c}\u{62d}\u{62e}\u{62f}\u{630}\u{631}\u{632}\u{633}\u{634}\u{635}\u{636}\u{637}\u{638}\u{639}\u{63a}�����\u{640}\u{641}\u{642}\u{643}\u{644}\u{645}\u{646}\u{647}\u{648}\u{649}\u{64a}\u{64b}\u{64c}\u{64d}\u{64e}\u{64f}\u{650}\u{651}\u{652}�������������";
#[rustfmt::skip]
const ISO_8859_7: &str = "\u{a0}‘’£��¦§¨©�«¬\u{ad}�―°±²³΄΅Ά·ΈΉΊ»Ό½ΎΏΐΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡ�ΣΤΥΦΧΨΩΪΫάέήίΰαβγδεζηθικλμνξοπρςστυφχψωϊϋόύώ�";
#[rustfmt::skip]
const ISO_8859_8: &str = "\u{a0}�¢£¤¥¦§¨©×«¬\u{ad}®¯°±²³´µ¶·¸¹÷»¼½¾��������������������������������‗\u{5d0}\u{5d1}\u{5d2}\u{5d3}\u{5d4}\u{5d5}\u{5d6}\u{5d7}\u{5d8}\u{5d9}\u{5da}\u{5db}\u{5dc}\u{5dd}\u{5de}\u{5df}\u{5e0}\u{5e1}\u{5e2}\u{5e3}\u{5e4}\u{5e5}\u{5e6}\u{5e7}\u{5e8}\u{5e9}\u{5ea}��\u{200e}\u{200f}�";
#[rustfmt::skip]
const ISO_8859_9: &str = "\u{a0}¡¢£¤¥¦§¨©ª«¬\u{ad}®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏĞÑÒÓÔÕÖ×ØÙÚÛÜİŞßàáâãäåæçèéêëìíîïğñòóôõö÷øùúûüışÿ";
#[rustfmt::skip]
const ISO_8859_10: &str = "\u{a0}ĄĒĢĪĨĶ§ĻĐŠŦŽ\u{ad}ŪŊ°ąēģīĩķ·ļđšŧž―ūŋĀÁÂÃÄÅÆĮČÉĘËĖÍÎÏÐŅŌÓÔÕÖŨØŲÚÛÜÝÞßāáâãäåæįčéęëėíîïðņōóôõöũøųúûüýþĸ";
#[rustfmt::skip]
const ISO_8859_11: &str = "\u{a0}กขฃคฅฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรฤลฦวศษสหฬอฮฯะ\u{e31}\u{e32}\u{e33}\u{e34}\u{e35}\u{e36}\u{e37}\u{e38}\u{e39}\u{e3a}����\u{e3f}\u{e40}\u{e41}\u{e42}\u{e43}\u{e44}\u{e45}\u{e46}\u{e47}\u{e48}\u{e49}\u{e4a}\u{e4b}\u{e4c}\u{e4d}\u{e4e}๏๐๑๒๓๔๕๖๗๘๙๚๛����";
#[rustfmt::skip]
const ISO_8859_13: &str = "\u{a0}”¢£¤„¦§Ø©Ŗ«¬\u{ad}®Æ°±²³“µ¶·ø¹ŗ»¼½¾æĄĮĀĆÄÅĘĒČÉŹĖĢĶĪĻŠŃŅÓŌÕÖ×ŲŁŚŪÜŻŽßąįāćäåęēčéźėģķīļšńņóōõö÷ųłśūüżž’";
#[rustfmt::skip]
const ISO_8859_14: &str = "\u{a0}Ḃḃ£ĊċḊ§Ẁ©ẂḋỲ\u{ad}®ŸḞḟĠġṀṁ¶ṖẁṗẃṠỳẄẅṡÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏŴÑÒÓÔÕÖṪØÙÚÛÜÝŶßàáâãäåæçèéêëìíîïŵñòóôõöṫøùúûüýŷÿ";
#[rustfmt::skip]
const ISO_8859_15: &str = "\u{a0}¡¢£€¥Š§š©ª«¬\u{ad}®¯°±²³Žµ¶·ž¹º»ŒœŸ¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞßàáâãäåæçèéêëìíîïðñòóôõö÷øùúûüýþÿ";
#[rustfmt::skip]
const ISO_8859_16: &str = "\u{a0}ĄąŁ€„Š§š©Ș«Ź\u{ad}źŻ°±ČłŽ”¶·žčș»ŒœŸżÀÁÂĂÄĆÆÇÈÉÊËÌÍÎÏĐŃÒÓÔŐÖŚŰÙÚÛÜĘȚßàáâăäćæçèéêëìíîïđńòóôőöśűùúûüęțÿ";
#[rustfmt::skip]
const ROMAN8: &str = "\u{a0}ÀÂÈÊËÎÏ´ˋˆ¨˜ÙÛ₤¯Ýý°ÇçÑñ¡¿¤£¥§ƒ¢âêôûáéóúàèòùäëöüÅîØÆåíøæÄìÖÜÉïßÔÁÃãÐðÍÌÓÒÕõŠšÚŸÿÞþ·µ¶¾—¼½ªº«■»±�";
#[rustfmt::skip]
const KOI8_U: &str = "─│┌┐└┘├┤┬┴┼▀▄█▌▐░▒▓⌠■•√≈≤≥\u{a0}⌡°²·÷═║╒ёє╔ії╗╘╙╚╛ґ╝╞╟╠╡ЁЄ╣ІЇ╦╧╨╩╪Ґ╬©юабцдефгхийклмнопярстужвьызшэщчъЮАБЦДЕФГХИЙКЛМНОПЯРСТУЖВЬЫЗШЭЩЧЪ";
#[rustfmt::skip]
const VSCII: &str = "\u{0}\u{1}Ẳ\u{3}\u{4}ẴẪ\u{7}\u{8}\u{9}\u{a}\u{b}\u{c}\u{d}\u{e}\u{f}\u{10}\u{11}\u{12}\u{13}Ỷ\u{15}\u{16}\u{17}\u{18}Ỹ\u{1a}\u{1b}\u{1c}\u{1d}Ỵ\u{1f} !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~\u{7f}ẠẮẰẶẤẦẨẬẼẸẾỀỂỄỆỐỒỔỖỘỢỚỜỞỊỎỌỈỦŨỤỲÕắằặấầẨậẽẹếềểễệốồổỗỠƠộờởịỰỨỪỬơớƯÀÁÂÃẢĂẳẵÈÉÊẺÌÍĨỳĐứÒÓÔạỷừửÙÚỹỵÝỡưàáâãảăữẫèéêẻìíĩỉđựòóôõỏọụùúũủýợỮ";
#[rustfmt::skip]
const DEC_MCS: &str = "\u{a0}¡¢£�¥�§¤©ª«����°±²³�µ¶·�¹º»¼½�¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ�ÑÒÓÔÕÖŒØÙÚÛÜŸ�ßàáâãäåæçèéêëìíîï�ñòóôõöœøùúûüÿ��";
#[rustfmt::skip]
const MAZOVIA: &str = "ÇüéâäàąçêëèïîćÄĄĘęłôöĆûùŚÖÜ�Ł¥śƒŹŻóÓńŃźż¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
const SETS: &[(&str, Kind)] = &[
    ("UTF-8", Utf8),
    ("ISO-8859-1:1998 (Latin-1, West Europe)", Table(ISO_8859_1)),
    ("ISO-8859-2:1999 (Latin-2, East Europe)", Table(ISO_8859_2)),
    ("ISO-8859-3:1999 (Latin-3, South Europe)", Table(ISO_8859_3)),
    ("ISO-8859-4:1998 (Latin-4, North Europe)", Table(ISO_8859_4)),
    ("ISO-8859-5:1999 (Latin/Cyrillic)", Table(ISO_8859_5)),
    ("ISO-8859-6:1999 (Latin/Arabic)", Table(ISO_8859_6)),
    ("ISO-8859-7:1987 (Latin/Greek)", Table(ISO_8859_7)),
    ("ISO-8859-8:1999 (Latin/Hebrew)", Table(ISO_8859_8)),
    ("ISO-8859-9:1999 (Latin-5, Turkish)", Table(ISO_8859_9)),
    ("ISO-8859-10:1998 (Latin-6, Nordic)", Table(ISO_8859_10)),
    ("ISO-8859-11:2001 (Latin/Thai)", Table(ISO_8859_11)),
    ("ISO-8859-13:1998 (Latin-7, Baltic)", Table(ISO_8859_13)),
    ("ISO-8859-14:1998 (Latin-8, Celtic)", Table(ISO_8859_14)),
    ("ISO-8859-15:1999 (Latin-9, \"euro\")", Table(ISO_8859_15)),
    ("ISO-8859-16:2001 (Latin-10, Balkan)", Table(ISO_8859_16)),
    ("KOI8-U", Table(KOI8_U)),
    ("KOI8-R", Page(20866)),
    ("HP-ROMAN8", Table(ROMAN8)),
    ("VSCII", Table(VSCII)),
    ("DEC-MCS", Table(DEC_MCS)),
    ("Win1250 (Central European)", Page(1250)),
    ("Win1251 (Cyrillic)", Page(1251)),
    ("Win1252 (Western)", Page(1252)),
    ("Win1253 (Greek)", Page(1253)),
    ("Win1254 (Turkish)", Page(1254)),
    ("Win1255 (Hebrew)", Page(1255)),
    ("Win1256 (Arabic)", Page(1256)),
    ("Win1257 (Baltic)", Page(1257)),
    ("Win1258 (Vietnamese)", Page(1258)),
    ("CP437", Page(437)),
    ("CP620 (Mazovia)", Table(MAZOVIA)),
    ("CP819", Page(28591)),
    ("CP852", Page(852)),
    ("CP878", Page(20866)),
    ("Use font encoding", Table(ISO_8859_1)),
];

/// Names for the list of the configuration window.
pub fn names() -> Vec<String> {
    SETS.iter().map(|(n, _)| n.to_string()).collect()
}
/// Accepts `cp1252`, `1252`, `latin1`, `ISO-8859-2` and the full names of the list.
fn find(name: &str) -> Kind {
    let plain = |s: &str| -> String {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    if name.trim().is_empty() {
        return Utf8;
    }
    let wanted = plain(name);
    if let Some((_, kind)) = SETS
        .iter()
        .find(|(n, _)| plain(n) == wanted)
        .or_else(|| SETS.iter().find(|(n, _)| plain(n).starts_with(&wanted)))
    {
        return *kind;
    }
    let digits = wanted
        .trim_start_matches("windows")
        .trim_start_matches("cp")
        .trim_start_matches("ibm");
    match digits.parse() {
        Ok(65001) => Utf8,
        // SAFETY: plain query.
        Ok(page) if unsafe { IsValidCodePage(page) } != 0 => Page(page),
        _ if wanted.starts_with("latin") => Table(ISO_8859_1),
        _ => Utf8,
    }
}
#[derive(Debug, PartialEq)]
pub enum Decoded {
    Char(char),
    /// More bytes are needed.
    Partial,
    Invalid,
    /// The sequence broke, and this byte must be read again.
    Again,
}
/// Translates between bytes and characters, keeping unfinished sequences.
pub struct Charset {
    kind: Kind,
    pending: Vec<u8>,
}
impl Charset {
    pub fn new(name: &str) -> Self {
        Self {
            kind: find(name),
            pending: vec![],
        }
    }
    pub fn is_utf8(&self) -> bool {
        matches!(self.kind, Utf8)
    }
    pub fn reset(&mut self) {
        self.pending.clear();
    }
    pub fn decode(&mut self, b: u8) -> Decoded {
        use Decoded::*;
        match self.kind {
            Utf8 => {
                if self.pending.is_empty() && b < 0x80 {
                    return Char(b as char);
                }
                let first = self.pending.is_empty();
                self.pending.push(b);
                match std::str::from_utf8(&self.pending) {
                    Ok(s) => {
                        let c = s.chars().next().unwrap();
                        self.pending.clear();
                        Char(c)
                    }
                    Err(e) if e.error_len().is_none() => Partial,
                    Err(_) => {
                        self.pending.clear();
                        if first { Invalid } else { Again }
                    }
                }
            }
            Table(t) => {
                let start = 256 - t.chars().count();
                Char(match (b as usize).checked_sub(start) {
                    Some(at) => t.chars().nth(at).unwrap(),
                    None => b as char,
                })
            }
            Page(page) => {
                self.pending.push(b);
                // SAFETY: the buffers are valid for the given lengths.
                unsafe {
                    if self.pending.len() == 1 && IsDBCSLeadByteEx(page, b) != 0 {
                        return Partial;
                    }
                    let mut out = [0u16; 4];
                    let n = MultiByteToWideChar(
                        page,
                        0,
                        self.pending.as_ptr(),
                        self.pending.len() as i32,
                        out.as_mut_ptr(),
                        4,
                    );
                    self.pending.clear();
                    char::decode_utf16(out[..n.max(0) as usize].iter().copied())
                        .next()
                        .and_then(Result::ok)
                        .map_or(Invalid, Char)
                }
            }
        }
    }
    /// Characters that the set lacks become `?`.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        match self.kind {
            Utf8 => text.into(),
            Table(t) => {
                let start = 256 - t.chars().count();
                text.chars()
                    .map(|c| {
                        if (c as usize) < start.min(0xa0) && (c as usize) < 0x80 {
                            return c as u8;
                        }
                        let at = t.chars().position(|x| x == c);
                        at.map_or(b'?', |at| (at + start) as u8)
                    })
                    .collect()
            }
            Page(page) => {
                let mut w = wide(text);
                w.pop();
                let mut out = vec![0; w.len() * 4];
                // SAFETY: the buffers are valid for the given lengths.
                let n = unsafe {
                    WideCharToMultiByte(
                        page,
                        0,
                        w.as_ptr(),
                        w.len() as i32,
                        out.as_mut_ptr(),
                        out.len() as i32,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                    )
                };
                out.truncate(n.max(0) as usize);
                out
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn all(name: &str, data: &[u8]) -> String {
        let mut c = Charset::new(name);
        let mut out = String::new();
        for b in data {
            loop {
                match c.decode(*b) {
                    Decoded::Char(c) => out.push(c),
                    Decoded::Partial => {}
                    Decoded::Invalid => out.push('\u{fffd}'),
                    Decoded::Again => {
                        out.push('\u{fffd}');
                        continue;
                    }
                }
                break;
            }
        }
        out
    }
    #[test]
    fn round_trips() {
        for (name, text) in [
            ("UTF-8", "añ€😀"),
            ("", "añ€"),
            ("ISO-8859-1:1998 (Latin-1, West Europe)", "año"),
            ("ISO-8859-15", "10 €"),
            ("latin1", "ñandú"),
            ("cp850", "ñandú"),
            ("CP437", "ñ░║"),
            ("KOI8-U", "Їжак"),
            ("KOI8-R", "Привет"),
            ("Win1252 (Western)", "“€”"),
            ("cp932", "日本 x"),
            ("CP620 (Mazovia)", "łódź"),
        ] {
            let bytes = Charset::new(name).encode(text);
            assert_eq!(all(name, &bytes), text, "{name}");
        }
        assert_eq!(all("ISO-8859-1", b"\x85a"), "\u{85}a");
        assert_eq!(all("UTF-8", b"\xc3(\xff"), "\u{fffd}(\u{fffd}");
        assert_eq!(Charset::new("ISO-8859-1").encode("€"), b"?");
    }
}
