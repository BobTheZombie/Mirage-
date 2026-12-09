#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

const CAP: usize = 128;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit { None, Echo(u8), Erase, Submit, Cancel, Clear }
struct Line { bytes: [u8; CAP], len: usize, cr: bool, escape: u8 }
impl Line {
    const fn new() -> Self { Self { bytes: [0; CAP], len: 0, cr: false, escape: 0 } }
    fn feed(&mut self, b: u8) -> Edit {
        if self.escape == 1 {
            self.escape = if b == b'[' || b == b'O' { 2 } else { 0 };
            return Edit::None;
        }
        if self.escape == 2 {
            if (0x40..=0x7e).contains(&b) { self.escape = 0; }
            return Edit::None;
        }
        if b == b'\n' && self.cr { self.cr = false; return Edit::None; }
        self.cr = b == b'\r';
        match b {
            0x1b => { self.escape = 1; Edit::None }
            b'\r' | b'\n' => Edit::Submit,
            3 => { self.len = 0; Edit::Cancel }
            12 => Edit::Clear,
            8 | 127 if self.len > 0 => { self.len -= 1; Edit::Erase }
            0x20..=0x7e if self.len < CAP => {
                self.bytes[self.len] = b; self.len += 1; Edit::Echo(b)
            }
            _ => Edit::None,
        }
    }
    fn text(&self) -> &str { core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("") }
    fn reset(&mut self) { self.len = 0; }
}

// A bounded argument lexer: whitespace, single/double quotes, and escaped
// characters outside single quotes. No expansion or pipeline semantics yet.
fn split_args(input: &str, buf: &mut [u8; 128], spans: &mut [(usize,usize); 15]) -> Result<usize, ()> {
    let mut bytes = input.bytes().peekable();
    let (mut pos, mut count) = (0usize, 0usize);
    while let Some(b) = bytes.peek().copied() {
        if b.is_ascii_whitespace() { bytes.next(); continue; }
        if count == spans.len() { return Err(()); }
        let start = pos;
        let mut quote = 0u8;
        while let Some(b) = bytes.next() {
            if quote == 0 && b.is_ascii_whitespace() { break; }
            if b == b'\\' && quote == 0 {
                let c = bytes.next().ok_or(())?;
                *buf.get_mut(pos).ok_or(())? = c; pos += 1;
            } else if b == b'\'' || b == b'"' {
                if quote == 0 { quote = b; continue; }
                if quote == b { quote = 0; continue; }
                *buf.get_mut(pos).ok_or(())? = b; pos += 1;
            } else {
                *buf.get_mut(pos).ok_or(())? = b; pos += 1;
            }
        }
        if quote != 0 { return Err(()); }
        spans[count] = (start, pos); count += 1;
    }
    Ok(count)
}
#[cfg(target_os = "none")]
mod terminal {
    use super::{Edit, Line};
    use spider_rs::syscall::{self, DirEntry};
    use core::fmt::{self, Write};
    struct Output;
    impl Write for Output {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            let mut bytes = s.as_bytes();
            while !bytes.is_empty() {
                let n = syscall::write(1, bytes);
                if n <= 0 || n as usize > bytes.len() { return Err(fmt::Error); }
                bytes = &bytes[n as usize..];
            }
            Ok(())
        }
    }
    fn out(s: &str) { let _ = Output.write_str(s); }
    fn cwd() -> [u8; 129] {
        let mut path = [0u8; 129];
        let r = unsafe { syscall::syscall3(34, path.as_mut_ptr() as usize, path.len(), 0) };
        if r < 0 { path[0] = b'?'; path[1] = 0; }
        path
    }
    fn cstr(bytes: &[u8]) -> &str {
        let n = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        core::str::from_utf8(&bytes[..n]).unwrap_or("?")
    }
    fn prompt() {
        let uid = unsafe { syscall::syscall0(121) };
        let path = cwd();
        let _ = write!(Output, "mirage:{}{} ", cstr(&path), if uid == 0 { "#" } else { "$" });
    }
    fn error(command: &str) { let _ = writeln!(Output, "{}: operation failed", command); }
    fn cd(path: &str) {
        let mut nul = [0u8; 129];
        if path.len() >= nul.len() { error("cd"); return; }
        nul[..path.len()].copy_from_slice(path.as_bytes());
        if unsafe { syscall::syscall1(32, nul.as_ptr() as usize) } < 0 { error("cd"); }
    }
    fn ls(path: &str) {
        let Ok(fd) = syscall::open(path) else { error("ls"); return; };
        let mut entries = [DirEntry::empty(); 4];
        loop {
            match syscall::read_entries(fd as usize, &mut entries) {
                Ok(0) => break,
                Ok(n) if n <= entries.len() => for entry in &entries[..n] {
                    let _ = writeln!(Output, "{}{}", cstr(&entry.name), if entry.kind == 4 { "/" } else { "" });
                },
                _ => { error("ls"); break; }
            }
        }
        let _ = syscall::close(fd as usize);
    }
    fn cat(path: &str) {
        let Ok(fd) = syscall::open(path) else { error("cat"); return; };
        let mut bytes = [0u8; 512];
        loop {
            match syscall::read(fd as usize, &mut bytes) {
                Ok(0) => break,
                Ok(n) if n <= bytes.len() => {
                    for byte in &mut bytes[..n] {
                        if !matches!(*byte, b'\n' | b'\r' | b'\t' | 0x20..=0x7e) { *byte = b'?'; }
                    }
                    if let Ok(text) = core::str::from_utf8(&bytes[..n]) { out(text); }
                }
                _ => { error("cat"); break; }
            }
        }
        let _ = syscall::close(fd as usize);
        out("\n");
    }
    fn clear() { out("\x0c"); }
    fn external(cmd: &str, tail: &str) {
        let mut path_buf = [0u8; 129];
        let path = if cmd.starts_with('/') { cmd } else {
            if cmd.contains('/') || cmd.len() > 32 { error("exec"); return; }
            let prefix = b"/usr/bin/";
            path_buf[..prefix.len()].copy_from_slice(prefix);
            path_buf[prefix.len()..prefix.len()+cmd.len()].copy_from_slice(cmd.as_bytes());
            core::str::from_utf8(&path_buf[..prefix.len()+cmd.len()]).unwrap_or("")
        };
        let mut args = [""; 16];
        args[0] = path;
        let mut n = 1;
        let mut buf = [0u8; 128];
        let mut spans = [(0usize, 0usize); 15];
        let count = match super::split_args(tail, &mut buf, &mut spans) {
            Ok(count) => count,
            Err(()) => { out("exec: invalid quoting or too many arguments\n"); return; }
        };
        for &(start, end) in &spans[..count] {
            args[n] = core::str::from_utf8(&buf[start..end]).unwrap_or("");
            n += 1;
        }
        let dir = cwd();
        let env = [("PATH", "/usr/bin"), ("HOME", "/"), ("PWD", cstr(&dir)), ("LANG", "C"), ("TERM", "dumb"), ("SHELL", "/usr/bin/terminator-rs")];
        match syscall::spawn(path, &args[..n], &env) {
            Ok(pid) => match syscall::wait(pid) {
                Ok(status) => { let _ = writeln!(Output, "[exit {}]", if status & 127 == 0 { (status >> 8) & 255 } else { 128 + (status & 127) }); },
                Err(e) => { let _ = writeln!(Output, "wait: error {:#x}", e as usize); }
            },
            Err(e) => { let _ = writeln!(Output, "{}: spawn error {:#x}", cmd, e as usize); }
        }
    }
    fn command(line: &str) -> bool {
        let line = line.trim();
        let split = line.find(char::is_whitespace).unwrap_or(line.len());
        let (cmd, tail) = line.split_at(split);
        let arg = tail.trim();
        match cmd {
            "" => {},
            "help" => out("help  clear  echo  pwd  cd  ls  cat  uname  id  pid  exit\nExternal commands: /usr/bin/NAME or NAME; quoted arguments supported.\nCtrl-C cancels input; Ctrl-L clears the console.\n"),
            "clear" => clear(),
            "echo" => external(cmd, arg),
            "pwd" => { out(cstr(&cwd())); out("\n"); },
            "cd" => cd(if arg.is_empty() { "/" } else { arg }),
            "ls" => ls(if arg.is_empty() { "." } else { arg }),
            "cat" if !arg.is_empty() => cat(arg),
            "cat" => out("usage: cat FILE\n"),
            "uname" if arg == "-a" => out("GNU/Mirage x86_64\n"),
            "uname" => out("Mirage\n"),
            "id" => { let _ = writeln!(Output, "uid={} euid={} gid={}", unsafe { syscall::syscall0(120) }, unsafe { syscall::syscall0(121) }, unsafe { syscall::syscall0(123) }); },
            "pid" => { let _ = writeln!(Output, "{}", syscall::getpid()); },
            "exit" => return false,
            _ => external(cmd, arg),
        }
        true
    }
    pub fn run() -> ! {
        out("TERMINATOR-RS [RUNNING]\nGNU/Mirage interactive console\nType 'help' for commands.\n\n");
        let mut line = Line::new();
        prompt();
        loop {
            let mut input = [0u8; 1];
            match syscall::read_waitable(0, &mut input) {
                Ok(0) => { syscall::yield_now(); continue; }
                Ok(1) => {},
                Err(error) if syscall::read_retryable(error) => {
                    syscall::yield_now();
                    continue;
                }
                Err(error) => {
                    let _ = writeln!(Output, "\nterminator-rs: stdin read failed (raw={:#x})", error as u64);
                    syscall::exit(1);
                }
                Ok(count) => {
                    let _ = writeln!(Output, "\nterminator-rs: invalid stdin byte count {}", count);
                    syscall::exit(1);
                }
            }
            match line.feed(input[0]) {
                Edit::None => {},
                Edit::Echo(b) => { let _ = syscall::write(1, &[b]); }
                Edit::Erase => out("\x08 \x08"),
                Edit::Cancel => { out("^C\n"); prompt(); }
                Edit::Clear => { clear(); prompt(); out(line.text()); }
                Edit::Submit => {
                    out("\n");
                    if !command(line.text()) { out("logout\n"); syscall::exit(0); }
                    line.reset(); prompt();
                }
            }
        }
    }
}
#[cfg(target_os = "none")]
core::arch::global_asm!(include_str!("entry.S"));

#[cfg(target_os = "none")]
#[no_mangle]
pub extern "C" fn __mirage_rust_start() -> ! { terminal::run() }
#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! { spider_rs::syscall::exit(1) }
#[cfg(not(target_os = "none"))]
fn main() { eprintln!("terminator-rs: build for Mirage to use the system console"); }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn editing_and_submit() {
        let mut line = Line::new();
        assert_eq!(line.feed(b'a'), Edit::Echo(b'a'));
        assert_eq!(line.feed(127), Edit::Erase);
        assert_eq!(line.feed(8), Edit::None);
        line.feed(b'b');
        assert_eq!(line.feed(b'\r'), Edit::Submit);
        assert_eq!(line.text(), "b");
        line.reset();
        assert_eq!(line.feed(b'\n'), Edit::None);
    }
    #[test] fn line_is_bounded_and_cancelled() {
        let mut line = Line::new();
        for _ in 0..CAP { line.feed(b'x'); }
        assert_eq!(line.feed(b'y'), Edit::None);
        assert_eq!(line.text().len(), CAP);
        assert_eq!(line.feed(3), Edit::Cancel);
        assert_eq!(line.text(), "");
    }
    #[test] fn serial_arrow_sequence_is_not_command_text() {
        let mut line = Line::new();
        for b in b"\x1b[A" { assert_eq!(line.feed(*b), Edit::None); }
        assert_eq!(line.feed(b'x'), Edit::Echo(b'x'));
        assert_eq!(line.text(), "x");
    }
}

#[cfg(test)]
#[test]
fn quoted_argument_lexer_preserves_case() {
    let mut buf = [0;128]; let mut spans = [(0,0);15];
    assert_eq!(split_args("Foo 'Hello World' \"\"", &mut buf, &mut spans), Ok(3));
    assert_eq!(&buf[spans[0].0..spans[0].1], b"Foo");
    assert_eq!(&buf[spans[1].0..spans[1].1], b"Hello World");
    assert_eq!(spans[2].0, spans[2].1);
    assert!(split_args("'unterminated", &mut buf, &mut spans).is_err());
}
