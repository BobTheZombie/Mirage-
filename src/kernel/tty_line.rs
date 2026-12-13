//! Single-console termios processing. The hardware input queue is separate
//! from these cooked records. A full queue must still process control keys.
pub use mirage_abi::termios::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputAction {
    None,
    Echo(u8),
    Erase(usize),
    Signal(u8),
}

const CAPACITY: usize = 1024;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Data,
    Delimiter,
    Eof,
}

pub struct TerminalLine {
    pub settings: Termios,
    pending: [u8; CAPACITY],
    // A VEOF marker occupies a slot but never becomes user data. An
    // explicit boundary preserves quoted delimiters and later cc changes.
    boundary: [Boundary; CAPACITY],
    len: usize,
    committed: usize,
    quoted: bool,
    paused: bool,
    last_raw_byte_ns: u128,
}

impl TerminalLine {
    pub const fn new() -> Self {
        let mut settings = Termios::raw();
        // Preserve the original Terminator byte input and serial CRLF.
        settings.oflag = OPOST | ONLCR;
        Self {
            settings,
            pending: [0; CAPACITY],
            boundary: [Boundary::Data; CAPACITY],
            len: 0,
            committed: 0,
            quoted: false,
            paused: false,
            last_raw_byte_ns: 0,
        }
    }
    pub fn configure(&mut self, settings: Termios) -> bool {
        if !settings.supported() {
            return false;
        }
        if (self.settings.lflag ^ settings.lflag) & ICANON != 0 {
            // Preserve unread bytes on TCSANOW/TCSADRAIN. Raw -> cooked
            // makes already buffered data one record without inventing LF.
            let mut n = 0;
            for i in 0..self.len {
                if self.boundary[i] != Boundary::Eof {
                    self.pending[n] = self.pending[i];
                    self.boundary[n] = Boundary::Data;
                    n += 1;
                }
            }
            self.len = n;
            self.committed = 0;
            if settings.lflag & ICANON != 0 && n != 0 {
                self.boundary[n - 1] = Boundary::Delimiter;
                self.committed = n;
            }
        }
        if settings.iflag & IXON == 0 {
            self.paused = false;
        }
        self.quoted = false;
        self.settings = settings;
        true
    }
    pub fn canonical(&self) -> bool {
        self.flag(ICANON)
    }
    pub fn ready(&self) -> bool {
        self.committed > 0
    }
    pub fn available(&self) -> usize {
        if self.canonical() {
            self.boundary[..self.committed]
                .iter()
                .filter(|b| **b != Boundary::Eof)
                .count()
        } else {
            self.len
        }
    }
    pub fn poll_readable(&self) -> bool {
        if self.canonical() {
            self.ready()
        } else if self.settings.cc[VTIME] != 0 {
            self.len > 0
        } else {
            self.len >= (self.settings.cc[VMIN] as usize).max(1)
        }
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn flush(&mut self) {
        self.len = 0;
        self.committed = 0;
        self.quoted = false;
    }
    fn flag(&self, flag: u32) -> bool {
        self.settings.lflag & flag != 0
    }
    fn matches(&self, index: usize, byte: u8) -> bool {
        self.settings.cc[index] != 0 && self.settings.cc[index] == byte
    }
    pub fn echo_control(&self, byte: u8) -> bool {
        self.flag(ECHOCTL) && byte.is_ascii_control() && !matches!(byte, b'\t' | b'\n')
    }
    fn erase(&mut self, byte: u8, word: bool) -> InputAction {
        let start = self.len;
        if word {
            while self.len > self.committed && self.pending[self.len - 1].is_ascii_whitespace() {
                self.len -= 1;
            }
            while self.len > self.committed && !self.pending[self.len - 1].is_ascii_whitespace() {
                self.len -= 1;
            }
        } else if self.len > self.committed {
            self.len -= 1;
        }
        if !self.flag(ECHO) {
            return InputAction::None;
        }
        if !self.flag(ECHOE) {
            return InputAction::Echo(byte);
        }
        let columns = self.pending[self.len..start]
            .iter()
            .map(|&c| 1 + self.echo_control(c) as usize)
            .sum();
        InputAction::Erase(columns)
    }
    pub fn push(&mut self, mut byte: u8, now: u128) -> InputAction {
        use InputAction::*;
        let flags = self.settings.iflag;
        if flags & ISTRIP != 0 {
            byte &= 0x7f;
        }
        let quoted = core::mem::take(&mut self.quoted);
        if !quoted {
            byte = match byte {
                b'\r' if flags & IGNCR != 0 => return None,
                b'\r' if flags & ICRNL != 0 => b'\n',
                b'\n' if flags & INLCR != 0 => b'\r',
                _ => byte,
            };
            if flags & IXON != 0 {
                if self.matches(VSTOP, byte) {
                    self.paused = true;
                    return None;
                }
                if self.matches(VSTART, byte) {
                    self.paused = false;
                    return None;
                }
                if flags & IXANY != 0 {
                    self.paused = false;
                }
            }
            if self.flag(ISIG) {
                for (index, signal) in [(VINTR, 2), (VQUIT, 3), (VSUSP, 20)] {
                    if self.matches(index, byte) {
                        if !self.flag(NOFLSH) {
                            self.flush();
                            self.paused = false;
                        }
                        return Signal(signal);
                    }
                }
            }
            if self.flag(IEXTEN) && self.matches(VLNEXT, byte) {
                self.quoted = true;
                return None;
            }
        }
        let mut boundary = Boundary::Data;
        if self.canonical() && !quoted {
            if self.matches(VERASE, byte) {
                return self.erase(byte, false);
            }
            if self.flag(IEXTEN) && self.matches(VWERASE, byte) {
                return self.erase(byte, true);
            }
            if self.matches(VKILL, byte) {
                self.len = self.committed;
                if !self.flag(ECHO) {
                    return None;
                }
                return Echo(if self.flag(ECHOK) { b'\n' } else { byte });
            }
            if self.matches(VEOF, byte) {
                boundary = Boundary::Eof;
            } else if byte == b'\n'
                || self.matches(VEOL, byte)
                || (self.flag(IEXTEN) && self.matches(VEOL2, byte))
            {
                boundary = Boundary::Delimiter;
            }
        }
        // Reserve the final slot for a delimiter even on an overlong line.
        if self.len == CAPACITY
            || (self.canonical() && boundary == Boundary::Data && self.len == CAPACITY - 1)
        {
            return None;
        }
        self.pending[self.len] = byte;
        self.boundary[self.len] = boundary;
        self.len += 1;
        if boundary != Boundary::Data {
            self.committed = self.len;
        }
        if !self.canonical() {
            self.last_raw_byte_ns = now;
        }
        if boundary != Boundary::Eof
            && (self.flag(ECHO) || (self.canonical() && self.flag(ECHONL) && byte == b'\n'))
        {
            Echo(byte)
        } else {
            None
        }
    }
    fn consume(&mut self, count: usize) {
        self.pending.copy_within(count..self.len, 0);
        self.boundary.copy_within(count..self.len, 0);
        self.len -= count;
        self.committed = self.committed.saturating_sub(count);
    }
    pub fn read(&mut self, out: &mut [u8]) -> Option<usize> {
        if out.is_empty() {
            return Some(0);
        }
        if !self.ready() {
            return None;
        }
        let end = self.boundary[..self.committed]
            .iter()
            .position(|b| *b != Boundary::Data)?;
        let eof = self.boundary[end] == Boundary::Eof;
        let n = out.len().min(if eof { end } else { end + 1 });
        out[..n].copy_from_slice(&self.pending[..n]);
        self.consume(n + (eof && n == end) as usize);
        Some(n)
    }
    // VMIN=0 starts a timer for each blocked read. VMIN>0 uses an
    // inter-byte timer only after data has arrived. Neither affects poll.
    pub fn raw_ready(&self, n: usize, now: u128, started: u128) -> bool {
        let min = n.min(self.settings.cc[VMIN] as usize);
        let time = self.settings.cc[VTIME] as u128 * 100_000_000;
        if min == 0 {
            self.len > 0 || now.saturating_sub(started) >= time
        } else {
            self.len >= min
                || (time > 0
                    && self.len != 0
                    && now.saturating_sub(self.last_raw_byte_ns.max(started)) >= time)
        }
    }
    pub fn raw_read(
        &mut self,
        out: &mut [u8],
        now: u128,
        started: u128,
        nonblock: bool,
    ) -> Option<usize> {
        if out.is_empty() {
            return Some(0);
        }
        if nonblock {
            if self.len == 0 {
                return None;
            }
        } else if !self.raw_ready(out.len(), now, started) {
            return None;
        }
        let n = out.len().min(self.len);
        out[..n].copy_from_slice(&self.pending[..n]);
        self.consume(n);
        Some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical(flags: u32) -> TerminalLine {
        let mut t = TerminalLine::new();
        let mut settings = Termios::raw();
        settings.lflag = flags | ICANON;
        assert!(t.configure(settings));
        t
    }
    fn type_bytes(t: &mut TerminalLine, bytes: &[u8]) {
        for &b in bytes {
            t.push(b, 0);
        }
    }
    #[test]
    fn records_preserve_short_reads_empty_eof_and_unfinished_input() {
        let mut t = canonical(ECHO | ECHOE);
        let mut out = [0; 8];
        assert_eq!(t.push(b'a', 0), InputAction::Echo(b'a'));
        assert_eq!(t.push(127, 0), InputAction::Erase(1));
        type_bytes(&mut t, b"ab\ncd\x04\x04xyz");
        assert_eq!(t.available(), 5);
        assert_eq!(t.read(&mut out[..2]), Some(2));
        assert_eq!(&out[..2], b"ab");
        assert_eq!(t.read(&mut out), Some(1));
        assert_eq!(out[0], b'\n');
        assert_eq!(t.read(&mut out[..2]), Some(2));
        assert_eq!(&out[..2], b"cd");
        assert_eq!(t.read(&mut out), Some(0));
        assert!(!t.ready());
        assert_eq!(t.read(&mut out), None);
        assert_eq!(t.available(), 0);
    }
    #[test]
    fn kill_word_erase_quote_eol_and_disabled_characters() {
        let mut t = canonical(IEXTEN | ISIG);
        t.settings.cc[VEOL] = b';';
        t.settings.cc[VQUIT] = 0;
        type_bytes(&mut t, b"ok;bad\x15xy z\x17\x16\x03\0;tail");
        let mut out = [0; 16];
        assert_eq!(t.read(&mut out), Some(3));
        assert_eq!(&out[..3], b"ok;");
        assert_eq!(t.read(&mut out), Some(6));
        assert_eq!(&out[..6], b"xy \x03\0;");
        assert!(!t.ready());
    }
    #[test]
    fn cr_translation_echo_newline_and_postprocessing() {
        let mut t = canonical(ECHONL);
        t.settings.iflag = IGNCR | ICRNL | ISTRIP;
        type_bytes(&mut t, b"\xc1\r");
        assert!(!t.ready());
        t.settings.iflag = INLCR | ICRNL;
        assert_eq!(t.push(b'\n', 0), InputAction::None);
        assert_eq!(t.push(b'\r', 0), InputAction::Echo(b'\n'));
        let mut out = [0; 3];
        assert_eq!(t.read(&mut out), Some(3));
        assert_eq!(&out, b"A\r\n");
        t.settings.oflag = ONLCR;
        assert!(!t.settings.crlf());
        t.settings.oflag |= OPOST;
        assert!(t.settings.crlf());
        let mut unsupported = t.settings;
        unsupported.oflag |= 0x8000;
        assert!(!t.configure(unsupported));
        assert_ne!(t.settings, unsupported);
    }
    #[test]
    fn signals_and_flow_control_survive_full_buffer() {
        let mut t = canonical(ISIG | NOFLSH);
        t.settings.iflag = IXON;
        for _ in 0..CAPACITY + 50 {
            t.push(b'x', 0);
        }
        t.push(b'\n', 0);
        assert!(t.ready());
        t.push(19, 0);
        assert!(t.paused());
        t.push(17, 0);
        assert!(!t.paused());
        assert_eq!(t.push(26, 0), InputAction::Signal(20));
        assert_eq!(t.available(), CAPACITY);
        t.settings.lflag &= !NOFLSH;
        assert_eq!(t.push(3, 0), InputAction::Signal(2));
        assert_eq!(t.available(), 0);
        assert!(!t.ready());
        assert_eq!(t.push(28, 0), InputAction::Signal(3));
    }
    #[test]
    fn mode_changes_preserve_input_and_strip_eof_markers() {
        let mut t = canonical(0);
        type_bytes(&mut t, b"ab\x04cd");
        assert!(t.configure(Termios::raw()));
        let mut out = [0; 4];
        assert_eq!(t.raw_read(&mut out[..1], 0, 0, false), Some(1));
        assert_eq!(out[0], b'a');
        let mut s = t.settings;
        s.lflag = ICANON;
        assert!(t.configure(s));
        assert_eq!(t.read(&mut out), Some(3));
        assert_eq!(&out[..3], b"bcd");
    }
    #[test]
    fn raw_vmin_vtime_and_independent_timer_origins() {
        let mut t = TerminalLine::new();
        let mut out = [0; 8];
        t.settings.cc[VMIN] = 0;
        assert_eq!(t.raw_read(&mut out, 0, 0, false), Some(0));
        assert!(!t.poll_readable());
        t.settings.cc[VTIME] = 2;
        assert!(t.raw_ready(8, 200_000_000, 0));
        assert!(!t.raw_ready(8, 200_000_000, 50_000_000));
        assert_eq!(t.raw_read(&mut out, 200_000_000, 0, false), Some(0));
        t.settings.cc[VMIN] = 3;
        t.settings.cc[VTIME] = 0;
        t.push(b'a', 0);
        assert!(!t.poll_readable());
        assert_eq!(t.raw_read(&mut out, 0, 0, false), None);
        assert_eq!(t.raw_read(&mut out[..1], 0, 0, false), Some(1));
        t.settings.cc[VTIME] = 1;
        assert!(!t.raw_ready(8, 200_000_000, 0));
        t.push(b'x', 0);
        t.push(b'y', 50_000_000);
        assert_eq!(t.raw_read(&mut out, 100_000_000, 0, false), None);
        assert_eq!(t.raw_read(&mut out, 150_000_000, 0, false), Some(2));
        assert_eq!(t.raw_read(&mut out, 0, 0, true), None);
        t.push(b'a', 0);
        assert_eq!(t.raw_read(&mut out, 0, 0, true), Some(1));
    }
}
