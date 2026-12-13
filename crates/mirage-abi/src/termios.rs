//! Native console termios layout, shared by the kernel and the interactive shell.
pub const ISTRIP: u32 = 0x20;
pub const INLCR: u32 = 0x40;
pub const IGNCR: u32 = 0x80;
pub const ICRNL: u32 = 0x100;
pub const IXON: u32 = 0x400;
pub const IXANY: u32 = 0x800;
pub const OPOST: u32 = 1;
pub const ONLCR: u32 = 4;
pub const ISIG: u32 = 1;
pub const ICANON: u32 = 2;
pub const ECHO: u32 = 8;
pub const ECHOE: u32 = 0x10;
pub const ECHOK: u32 = 0x20;
pub const ECHONL: u32 = 0x40;
pub const NOFLSH: u32 = 0x80;
pub const TOSTOP: u32 = 0x100;
pub const ECHOCTL: u32 = 0x200;
pub const IEXTEN: u32 = 0x8000;
pub const CS8_CREAD: u32 = 0xb0;
pub const VINTR: usize = 0;
pub const VQUIT: usize = 1;
pub const VERASE: usize = 2;
pub const VKILL: usize = 3;
pub const VEOF: usize = 4;
pub const VTIME: usize = 5;
pub const VMIN: usize = 6;
pub const VSTART: usize = 8;
pub const VSTOP: usize = 9;
pub const VSUSP: usize = 10;
pub const VEOL: usize = 11;
pub const VWERASE: usize = 14;
pub const VLNEXT: usize = 15;
pub const VEOL2: usize = 16;
pub const B38400: u32 = 15;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Termios {
    pub iflag: u32,
    pub oflag: u32,
    pub cflag: u32,
    pub lflag: u32,
    pub cc: [u8; 32],
    pub ispeed: u32,
    pub ospeed: u32,
}
const _: () = assert!(core::mem::size_of::<Termios>() == 56);
impl Termios {
    pub const fn raw() -> Self {
        let mut cc = [0; 32];
        cc[VINTR] = 3;
        cc[VQUIT] = 28;
        cc[VERASE] = 127;
        cc[VKILL] = 21;
        cc[VEOF] = 4;
        cc[VMIN] = 1;
        cc[VSTART] = 17;
        cc[VSTOP] = 19;
        cc[VSUSP] = 26;
        cc[VWERASE] = 23;
        cc[VLNEXT] = 22;
        Self {
            iflag: 0,
            oflag: 0,
            cflag: CS8_CREAD,
            lflag: 0,
            cc,
            ispeed: B38400,
            ospeed: B38400,
        }
    }
    pub const fn cooked() -> Self {
        let mut settings = Self::raw();
        settings.iflag = ICRNL | IXON;
        settings.oflag = OPOST | ONLCR;
        settings.lflag = ICANON | ECHO | ECHOE | ECHOK | ECHOCTL | ISIG | IEXTEN;
        settings
    }
    pub fn supported(&self) -> bool {
        self.iflag & !(ISTRIP | INLCR | IGNCR | ICRNL | IXON | IXANY) == 0
            && self.oflag & !(OPOST | ONLCR) == 0
            && self.cflag == CS8_CREAD
            && self.lflag
                & !(ICANON
                    | ECHO
                    | ECHOE
                    | ECHOK
                    | ECHONL
                    | ECHOCTL
                    | NOFLSH
                    | IEXTEN
                    | ISIG
                    | TOSTOP)
                == 0
            && self.ispeed == B38400
            && self.ospeed == B38400
    }
    pub fn crlf(&self) -> bool {
        self.oflag & (OPOST | ONLCR) == OPOST | ONLCR
    }
}
