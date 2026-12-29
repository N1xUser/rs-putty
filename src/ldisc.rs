//! Local echo and local line editing.
use crate::{
    Options, Protocol,
    transport::{Input, Special},
};

/// Where a piece of input comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A key with its own code, such as Return or Backspace.
    Key,
    /// Ordinary typing, including Ctrl combinations.
    Typed,
    Paste,
}
/// What the input produces: messages for the server and text for the screen.
#[derive(Default)]
pub struct Result {
    pub send: Vec<Input>,
    pub echo: Vec<u8>,
}
impl Result {
    fn data(&mut self, bytes: &[u8]) {
        if let Some(Input::Data(last)) = self.send.last_mut() {
            last.extend(bytes);
        } else if !bytes.is_empty() {
            self.send.push(Input::Data(bytes.to_vec()));
        }
    }
    fn special(&mut self, s: Special) {
        self.send.push(Input::Special(s))
    }
}
pub struct Ldisc {
    protocol: Protocol,
    echo: u8,
    edit: u8,
    telnet_keys: bool,
    telnet_newline: bool,
    utf8: bool,
    remote: (bool, bool),
    line: Vec<Vec<u8>>,
    quote: bool,
}
impl Ldisc {
    pub fn new(protocol: Protocol, o: &Options) -> Self {
        let mut this = Self {
            protocol,
            echo: 0,
            edit: 0,
            telnet_keys: false,
            telnet_newline: false,
            utf8: true,
            remote: (false, false),
            line: vec![],
            quote: false,
        };
        this.configure(o);
        this
    }
    pub fn configure(&mut self, o: &Options) {
        self.echo = o.echo;
        self.edit = o.edit;
        self.telnet_keys = o.telnet_keys;
        self.telnet_newline = o.telnet_newline;
        self.utf8 = o.charset.eq_ignore_ascii_case("UTF-8") || o.charset.is_empty();
    }
    fn echoing(&self) -> bool {
        self.echo == 1 || self.echo == 0 && self.remote.0
    }
    fn editing(&self) -> bool {
        self.edit == 1 || self.edit == 0 && self.remote.1
    }
    /// Applies the state negotiated with the server. A half-written line is sent.
    pub fn mode(&mut self, echo: bool, edit: bool) -> Result {
        self.remote = (echo, edit);
        let mut out = Result::default();
        if !self.editing() {
            self.flush(&mut out);
        }
        out
    }
    fn flush(&mut self, out: &mut Result) {
        for c in std::mem::take(&mut self.line) {
            out.data(&c);
        }
        self.quote = false;
    }
    fn newline(&self, out: &mut Result) {
        match self.protocol {
            Protocol::Raw => out.data(b"\r\n"),
            Protocol::Telnet if self.telnet_newline => out.special(Special::Eol),
            _ => out.data(b"\r"),
        }
    }
    fn width(&self, c: &[u8]) -> usize {
        match c {
            [b] if *b < 32 || *b == 127 => 2,
            _ if !self.utf8 => 1,
            _ => std::str::from_utf8(c).map_or(1, unicode_width::UnicodeWidthStr::width),
        }
    }
    fn erase(&mut self, out: &mut Result) -> bool {
        let Some(c) = self.line.pop() else {
            return false;
        };
        for _ in 0..self.width(&c) {
            self.show(b"\x08 \x08", out);
        }
        true
    }
    fn show(&self, bytes: &[u8], out: &mut Result) {
        if self.echoing() {
            out.echo.extend(bytes)
        }
    }
    fn complete(&mut self, out: &mut Result) {
        self.show(b"\r\n", out);
        self.flush(out);
        self.newline(out);
    }
    fn insert(&mut self, b: u8, out: &mut Result) {
        let continues = self.utf8 && b & 0xc0 == 0x80 && !self.line.is_empty();
        if continues {
            self.line.last_mut().unwrap().push(b);
        } else {
            self.line.push(vec![b]);
        }
        if b < 32 || b == 127 {
            self.show(&[b'^', b ^ 64], out);
        } else {
            self.show(&[b], out);
        }
    }
    fn edit_byte(&mut self, b: u8, key: bool, out: &mut Result) {
        if std::mem::take(&mut self.quote) {
            return self.insert(b, out);
        }
        let raw = self.protocol == Protocol::Raw;
        match b {
            8 | 127 if key => {
                self.erase(out);
            }
            13 if key => self.complete(out),
            // Ctrl-W
            23 => {
                let mut was_space = true;
                while let Some(last) = self.line.last() {
                    let space = last == b" ";
                    if space && !was_space {
                        break;
                    }
                    was_space = space;
                    self.erase(out);
                }
            }
            // Ctrl-U
            21 => while self.erase(out) {},
            // Ctrl-R
            18 => {
                self.show(b"^R\r\n", out);
                for c in std::mem::take(&mut self.line) {
                    c.into_iter().for_each(|b| self.insert(b, out));
                }
            }
            // Ctrl-V
            22 => self.quote = true,
            3 | 26 | 28 => {
                while self.erase(out) {}
                if self.telnet_keys {
                    out.special(match b {
                        3 => Special::Telnet(244),
                        26 => Special::Telnet(237),
                        _ => Special::Telnet(238),
                    });
                } else {
                    self.insert(b, out);
                }
            }
            // Ctrl-D
            4 if self.line.is_empty() => out.special(Special::Eof),
            4 => self.flush(out),
            10 if raw => {
                if self.line.last().is_some_and(|c| c == b"\r") {
                    self.erase(out);
                    self.complete(out);
                } else {
                    self.insert(b, out);
                }
            }
            10 | 13 if !raw => self.complete(out),
            _ => self.insert(b, out),
        }
    }
    pub fn send(&mut self, bytes: &[u8], source: Source) -> Result {
        let mut out = Result::default();
        if self.editing() {
            for &b in bytes {
                let key = source == Source::Key || source == Source::Paste && b == 13;
                self.edit_byte(b, key, &mut out);
            }
            return out;
        }
        self.show(bytes, &mut out);
        if source == Source::Key && self.protocol == Protocol::Telnet {
            for &b in bytes {
                match b {
                    13 => self.newline(&mut out),
                    8 | 127 if self.telnet_keys => out.special(Special::Telnet(247)),
                    _ => out.data(&[b]),
                }
            }
        } else if self.telnet_keys && self.protocol == Protocol::Telnet && bytes == [3] {
            out.special(Special::Telnet(244))
        } else if self.telnet_keys && self.protocol == Protocol::Telnet && bytes == [26] {
            out.special(Special::Telnet(237))
        } else {
            out.data(bytes)
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sent(r: &Result) -> Vec<u8> {
        let mut all = vec![];
        for i in &r.send {
            match i {
                Input::Data(d) => all.extend(d),
                Input::Special(s) => all.extend(format!("<{s:?}>").bytes()),
                Input::Size(..) | Input::Options(_) => {}
            }
        }
        all
    }
    #[test]
    fn line_editing() {
        let mut l = Ldisc::new(Protocol::Raw, &Options::default());
        l.mode(true, true);
        let r = l.send("one tño".as_bytes(), Source::Typed);
        assert!(r.send.is_empty());
        assert_eq!(r.echo, "one tño".as_bytes());
        assert_eq!(l.send(&[8], Source::Key).echo, b"\x08 \x08");
        l.send(&[23], Source::Typed);
        l.send("two".as_bytes(), Source::Typed);
        let r = l.send(b"\r", Source::Key);
        assert_eq!(sent(&r), b"one two\r\n");
        assert_eq!(r.echo, b"\r\n");
        assert_eq!(sent(&l.send(&[4], Source::Typed)), b"<Eof>");
        l.send(b"part", Source::Typed);
        assert_eq!(sent(&l.mode(false, false)), b"part");
        assert_eq!(sent(&l.send(b"x\r", Source::Typed)), b"x\r");
    }
    #[test]
    fn telnet_keys() {
        let o = Options {
            telnet_keys: true,
            ..Default::default()
        };
        let mut l = Ldisc::new(Protocol::Telnet, &o);
        assert_eq!(sent(&l.send(b"\r", Source::Key)), b"<Eol>");
        assert_eq!(sent(&l.send(&[3], Source::Typed)), b"<Telnet(244)>");
        assert_eq!(sent(&l.send(b"ab", Source::Typed)), b"ab");
    }
}
