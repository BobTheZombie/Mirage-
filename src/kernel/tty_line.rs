//! Bounded single-console line discipline. No hardware baud-rate or parity control.
pub const ICRNL: u32 = 0x100;
pub const ICANON: u32 = 2;
pub const ECHO: u32 = 8;
pub const ISIG: u32 = 1;
pub const TOSTOP: u32 = 0x100;
const CS8_CREAD: u32 = 0xb0;
pub const VINTR: usize = 0;
pub const VQUIT: usize = 1;
pub const VERASE: usize = 2;
pub const VKILL: usize = 3;
pub const VEOF: usize = 4;
pub const VTIME: usize = 5;
pub const VMIN: usize = 6;
const VSUSP: usize = 10;
const B38400: u32 = 15;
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
impl Termios {
    pub const fn raw() -> Self {
        let mut cc = [0; 32];
        cc[VINTR] = 3; cc[VQUIT] = 28; cc[VERASE] = 127;
        cc[VKILL] = 21; cc[VEOF] = 4; cc[VMIN] = 1; cc[VSUSP]=26;
        Self { iflag: 0, oflag: 0, cflag: CS8_CREAD, lflag: 0,
            cc, ispeed: B38400, ospeed: B38400 }
    }
    pub fn supported(&self) -> bool {
        self.iflag & !ICRNL == 0 && self.oflag == 0 && self.cflag == CS8_CREAD
            && self.lflag & !(ICANON|ECHO|ISIG|TOSTOP) == 0
            && self.ispeed == B38400 && self.ospeed == B38400
    }
}
const _: () = assert!(core::mem::size_of::<Termios>() == 56);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputAction { None, Echo(u8), Erase(usize), Signal(u8) }
pub struct TerminalLine {
    pub settings: Termios,
    pending: [u8; 256],
    len: usize,
    offset: usize,
    ready: bool,
    raw_deadline: Option<u128>,
}
impl TerminalLine {
    pub const fn new() -> Self {
        Self { settings: Termios::raw(), pending: [0;256], len:0, offset:0, ready:false, raw_deadline:None }
    }
    pub fn configure(&mut self, settings: Termios) -> bool {
        if !settings.supported() { return false; }
        // No silent loss of queued input on a mode change.
        if self.settings.lflag & ICANON != settings.lflag & ICANON && (self.len != 0 || self.ready) {
            return false;
        }
        self.settings = settings;
        self.raw_deadline=None;
        true
    }
    pub fn canonical(&self) -> bool { self.settings.lflag & ICANON != 0 }
    pub fn ready(&self) -> bool { self.ready }
    pub fn raw_full(&self)->bool {self.len==self.pending.len()}
    pub fn flush(&mut self){self.len=0;self.offset=0;self.ready=false;self.raw_deadline=None;}
    fn matches(&self, index:usize, byte:u8) -> bool {
        self.settings.cc[index] != 0 && self.settings.cc[index] == byte
    }
    pub fn translate(&self, byte:u8) -> u8 {
        if self.settings.iflag & ICRNL != 0 && byte == b'\r' { b'\n' } else { byte }
    }
    pub fn signal_for(&self, byte:u8) -> Option<u8> {
        if self.settings.lflag & ISIG == 0 { None }
        else if self.matches(VINTR,byte) { Some(2) }
        else if self.matches(VQUIT,byte) { Some(3) }
        else if self.matches(VSUSP,byte) { Some(20) }
        else { None }
    }
    pub fn echo(&self) -> bool { self.settings.lflag & ECHO != 0 }
    pub fn push(&mut self, byte:u8) -> InputAction {
        if self.ready { return InputAction::None; }
        let byte = self.translate(byte);
        if let Some(sig) = self.signal_for(byte) {
            self.len=0; self.offset=0;
            return InputAction::Signal(sig);
        }
        if self.matches(VERASE,byte) || (self.settings.cc[VERASE] == 127 && byte == 8) {
            if self.len > 0 { self.len -= 1; if self.echo(){return InputAction::Erase(1);} }
            return InputAction::None;
        }
        if self.matches(VKILL,byte) {
            let n=self.len; self.len=0;
            return if self.echo(){InputAction::Erase(n)}else{InputAction::None};
        }
        if self.matches(VEOF,byte) {
            self.ready=true;
            return InputAction::None;
        }
        // Reserve a slot for newline. Overlong input is discarded until newline.
        if byte != b'\n' && self.len >= self.pending.len()-1 {return InputAction::None;}
        self.pending[self.len]=byte;self.len+=1;
        if byte==b'\n' {self.ready=true;}
        if self.echo(){InputAction::Echo(byte)}else{InputAction::None}
    }
    pub fn raw_push(&mut self,byte:u8,now:u128)->InputAction {
        let byte=self.translate(byte);
        if let Some(sig)=self.signal_for(byte){self.flush();return InputAction::Signal(sig);}
        if self.raw_full(){return InputAction::None;}
        self.pending[self.len]=byte;self.len+=1;
        let time=self.settings.cc[VTIME] as u128*100_000_000;
        if time!=0 && self.settings.cc[VMIN]!=0 {self.raw_deadline=Some(now.saturating_add(time));}
        if self.echo(){InputAction::Echo(byte)}else{InputAction::None}
    }
    pub fn raw_ready(&self,n:usize,now:u128)->bool {
        let min=core::cmp::min(n,self.settings.cc[VMIN] as usize);
        let time=self.settings.cc[VTIME];
        let expired=self.raw_deadline.is_some_and(|d|now>=d);
        if min==0 {self.len>0||time==0||expired} else {self.len>=min||(time!=0&&self.len>0&&expired)}
    }
    pub fn raw_read(&mut self,out:&mut [u8],now:u128,nonblock:bool,legacy:bool)->Option<usize>{
        if out.is_empty(){return Some(0);}
        let min=core::cmp::min(out.len(),self.settings.cc[VMIN] as usize);
        let time=self.settings.cc[VTIME] as u128*100_000_000;
        if min==0 && time!=0 && self.raw_deadline.is_none(){self.raw_deadline=Some(now.saturating_add(time));}
        let expired=self.raw_deadline.is_some_and(|d|now>=d);
        let available=self.len;
        let complete=if legacy||nonblock {available>0}
            else if min==0 {available>0||time==0||expired}
            else {available>=min||(time!=0&&available>0&&expired)};
        if !complete{return None;}
        let n=core::cmp::min(out.len(),available);
        out[..n].copy_from_slice(&self.pending[..n]);
        self.pending.copy_within(n..available,0);self.len-=n;self.raw_deadline=None;
        if self.len>0 && min>0 && time>0{self.raw_deadline=Some(now.saturating_add(time));}
        Some(n)
    }
    pub fn read(&mut self, out:&mut [u8]) -> Option<usize> {
        if out.is_empty(){return Some(0);}
        if !self.ready{return None;}
        let n=core::cmp::min(out.len(),self.len-self.offset);
        out[..n].copy_from_slice(&self.pending[self.offset..self.offset+n]);
        self.offset+=n;
        if self.offset==self.len{self.len=0;self.offset=0;self.ready=false;}
        Some(n)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn canonical_edit_and_eof(){
        let mut t=TerminalLine::new();let mut s=Termios::raw();s.lflag=ICANON|ECHO;
        assert!(t.configure(s));assert_eq!(t.push(b'a'),InputAction::Echo(b'a'));
        assert_eq!(t.push(127),InputAction::Erase(1));t.push(b'b');
        let mut b=[0;2];assert_eq!(t.read(&mut b),None);t.push(b'\n');
        assert_eq!(t.read(&mut b[..1]),Some(1));assert_eq!(b[0],b'b');
        assert_eq!(t.read(&mut b),Some(1));assert_eq!(b[0],b'\n');
        t.push(4);assert_eq!(t.read(&mut b),Some(0));assert_eq!(t.read(&mut b),None);
    }
    #[test] fn rejects_unsupported_and_signals(){
        let mut t=TerminalLine::new();let mut s=Termios::raw();s.oflag=1;
        assert!(!t.configure(s));s.oflag=0;s.lflag=ICANON|ISIG;
        assert!(t.configure(s));t.push(b'x');assert_eq!(t.push(3),InputAction::Signal(2));
        assert!(!t.ready());t.push(4);assert_eq!(t.read(&mut [0;1]),Some(0));
        assert_eq!(t.push(26),InputAction::Signal(20));
    }
    #[test] fn raw_vmin_vtime_modes(){
        let mut t=TerminalLine::new();let mut s=Termios::raw();let mut out=[0;8];
        s.cc[VMIN]=0;s.cc[VTIME]=0;assert!(t.configure(s));assert_eq!(t.raw_read(&mut out,0,false,false),Some(0));
        s.cc[VTIME]=2;assert!(t.configure(s));assert_eq!(t.raw_read(&mut out,0,false,false),None);assert_eq!(t.raw_read(&mut out,200_000_000,false,false),Some(0));
        s.cc[VMIN]=3;s.cc[VTIME]=0;assert!(t.configure(s));t.raw_push(b'a',0);assert_eq!(t.raw_read(&mut out,0,false,false),None);t.raw_push(b'b',0);t.raw_push(b'c',0);assert_eq!(t.raw_read(&mut out,0,false,false),Some(3));
        s.cc[VTIME]=1;assert!(t.configure(s));assert_eq!(t.raw_read(&mut out,0,false,false),None);t.raw_push(b'x',0);t.raw_push(b'y',50_000_000);assert_eq!(t.raw_read(&mut out,100_000_000,false,false),None);assert_eq!(t.raw_read(&mut out,150_000_000,false,false),Some(2));
        assert_eq!(t.raw_read(&mut out,0,true,false),None);
    }
}
