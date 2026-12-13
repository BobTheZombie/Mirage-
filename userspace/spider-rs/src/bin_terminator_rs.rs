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
// The native shell accepts a bounded pipeline. Tokens retain
// quoted/escaped metacharacters as literal argument bytes.
const MAX_STAGES:usize=4;
const MAX_ARGS:usize=16;
const MAX_REDIRECTS:usize=8;
type Span=(usize,usize);
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum RedirectKind { Read, Write, Append, Dup(u8), Close }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Redirect { fd:u8, kind:RedirectKind, path:Span }
const EMPTY_REDIRECT:Redirect=Redirect{fd:0,kind:RedirectKind::Read,path:(0,0)};
#[derive(Clone,Copy)]
struct Stage {
    args:[Span;MAX_ARGS], argc:usize,
    redirs:[Redirect;MAX_REDIRECTS], nr:usize,
}
impl Stage { const EMPTY:Self=Self{args:[(0,0);MAX_ARGS],argc:0,redirs:[EMPTY_REDIRECT;MAX_REDIRECTS],nr:0}; }
struct Pipeline { stages:[Stage;MAX_STAGES], count:usize, buf:[u8;CAP], special:bool, background:bool }
fn shell_word(input:&[u8],i:&mut usize,buf:&mut [u8;CAP],pos:&mut usize)->Result<Span,()>{
    let start=*pos;let initial=*i;let mut quote=0u8;
    while *i<input.len(){
        let b=input[*i];
        if quote==0&&(b.is_ascii_whitespace()||matches!(b,b'|'|b'<'|b'>'|b'&'|b';')){break;}
        *i+=1;
        if b==b'\\'&&quote==0{
            let next=*input.get(*i).ok_or(())?;*i+=1;
            *buf.get_mut(*pos).ok_or(())?=next;*pos+=1;
        }else if (b==b'\''||b==b'"')&&(quote==0||quote==b){
            quote=if quote==0{b}else{0};
        }else{
            *buf.get_mut(*pos).ok_or(())?=b;*pos+=1;
        }
    }
    if quote!=0||*i==initial{return Err(());}
    Ok((start,*pos))
}
fn parse_pipeline(line:&str)->Result<Pipeline,()>{
    let input=line.as_bytes();
    let mut p=Pipeline{stages:[Stage::EMPTY;MAX_STAGES],count:1,buf:[0;CAP],special:false,background:false};
    let(mut i,mut pos)=(0,0);
    while i<input.len(){
        if input[i].is_ascii_whitespace(){i+=1;continue;}
        let current=p.count-1;
        if input[i]==b'&' {
            if p.stages[current].argc == 0 || !input[i+1..].iter().all(u8::is_ascii_whitespace) {
                return Err(());
            }
            p.background = true;
            p.special = true;
            break;
        }
        if input[i]==b'|'{
            if p.stages[current].argc==0||p.count==MAX_STAGES{return Err(());}
            p.count+=1;p.special=true;i+=1;continue;
        }
        let mut fd=None;
        if input[i].is_ascii_digit()&&input.get(i+1).is_some_and(|b|matches!(*b,b'<'|b'>')){
            fd=Some(input[i]-b'0');i+=1;
        }
        if matches!(input[i],b'<'|b'>'){
            p.special=true;
            let op=input[i];i+=1;
            let target=fd.unwrap_or(if op==b'<'{0}else{1});
            let mut kind=if op==b'<'{RedirectKind::Read}else{RedirectKind::Write};
            if op==b'>'&&input.get(i)==Some(&b'>'){kind=RedirectKind::Append;i+=1;}
            let mut path=(0,0);
            if input.get(i)==Some(&b'&'){
                if kind==RedirectKind::Append{return Err(());}
                i+=1;
                let source=*input.get(i).ok_or(())?;i+=1;
                kind=if source==b'-'{RedirectKind::Close}
                    else if source.is_ascii_digit(){RedirectKind::Dup(source-b'0')}else{return Err(());};
                if input.get(i).is_some_and(|b|!b.is_ascii_whitespace()&&!matches!(*b,b'|'|b'<'|b'>')){return Err(());}
            }else{
                while input.get(i).is_some_and(|b|b.is_ascii_whitespace()){i+=1;}
                path=shell_word(input,&mut i,&mut p.buf,&mut pos)?;
                if path.0==path.1{return Err(());}
            }
            let s=&mut p.stages[current];
            if s.nr==MAX_REDIRECTS{return Err(());}
            s.redirs[s.nr]=Redirect{fd:target,kind,path};s.nr+=1;
        }else{
            let word=shell_word(input,&mut i,&mut p.buf,&mut pos)?;
            let s=&mut p.stages[current];
            if s.argc==MAX_ARGS{return Err(());}
            s.args[s.argc]=word;s.argc+=1;
        }
    }
    if p.special&&p.stages[p.count-1].argc==0{return Err(());}
    Ok(p)
}

#[cfg(target_os = "none")]
mod terminal {
    mod jobs;
    use jobs::Jobs;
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
    fn external(cmd: &str, tail: &str, jobs: &mut Jobs) {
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
        if !jobs.prepare(false) { return; }
        match syscall::spawn(path, &args[..n], &env) {
            Ok(pid) => jobs.launched(&[pid], false),
            Err(e) => {
                jobs.reclaim();
                let _ = writeln!(Output, "{}: spawn error {:#x}", cmd, e as usize);
            }
        }
    }
    use mirage_abi::syscall as abi;
    fn call2(n:u64,a:usize,b:usize)->isize{unsafe{syscall::syscall3(n as usize,a,b,0)}}
    fn dup_to(from:usize,to:usize)->bool{call2(abi::MIRAGE_SYSCALL_DUP2,from,to)>=0}
    fn pipe_pair()->Result<[usize;2],()>{
        let mut fds=[-1i32;2];
        if call2(abi::MIRAGE_SYSCALL_PIPE2,fds.as_mut_ptr() as usize,0)<0{return Err(());}
        if fds[0]<3||fds[1]<3{
            for fd in fds{if fd>=0{let _=syscall::close(fd as usize);}}
            return Err(());
        }
        Ok([fds[0] as usize,fds[1] as usize])
    }
    fn terminal_group(group:i32)->bool{
        // A shell reclaiming the console is itself in the background.
        let sigttou = 1u64 << (22 - 1);
        let mut old = 0u64;
        unsafe {
            let mask = abi::MIRAGE_SYSCALL_RT_SIGPROCMASK as usize;
            if syscall::syscall3(mask, 0, &sigttou as *const _ as usize, &mut old as *mut _ as usize) < 0 {
                return false;
            }
            let changed = syscall::syscall3(abi::MIRAGE_SYSCALL_IOCTL as usize, 0, 0x5410, &group as *const i32 as usize);
            let restored = syscall::syscall3(mask, 2, &old as *const _ as usize, 0);
            changed >= 0 && restored >= 0
        }
    }
    fn span_text(p:&super::Pipeline,span:super::Span)->&str{
        core::str::from_utf8(&p.buf[span.0..span.1]).unwrap_or("")
    }
    fn child_error(msg:&str)->!{
        let _=syscall::write(2,msg.as_bytes());syscall::exit(126)
    }
    fn apply_redirect(p:&super::Pipeline,r:super::Redirect)->bool{
        use super::RedirectKind::*;
        let target=r.fd as usize;
        match r.kind{
            Dup(source)=>dup_to(source as usize,target),
            Close=>{let _=syscall::close(target);true},
            Read|Write|Append=>{
                let path=span_text(p,r.path);
                let mut nul=[0u8;129];
                if path.len()>=nul.len(){return false;}
                nul[..path.len()].copy_from_slice(path.as_bytes());
                let flags=match r.kind{Read=>0,Write=>0o1|0o100|0o1000,Append=>0o1|0o100|0o2000,_=>unreachable!()};
                let fd=unsafe{syscall::syscall4(abi::MIRAGE_SYSCALL_OPENAT as usize,usize::MAX-99,nul.as_ptr() as usize,flags,0o666)};
                if fd<0{return false;}
                if fd as usize==target{return true;}
                let ok=dup_to(fd as usize,target);
                let _=syscall::close(fd as usize);ok
            }
        }
    }
    fn exec_stage(p:&super::Pipeline,index:usize)->!{
        let stage=&p.stages[index];
        let cmd=span_text(p,stage.args[0]);
        let mut executable=[0u8;129];
        let prefix=if cmd.contains('/') {""}else{"/usr/bin/"};
        if cmd.is_empty()||prefix.len()+cmd.len()>=executable.len(){child_error("exec: invalid command\n");}
        executable[..prefix.len()].copy_from_slice(prefix.as_bytes());
        executable[prefix.len()..prefix.len()+cmd.len()].copy_from_slice(cmd.as_bytes());
        let mut strings=[[0u8;129];super::MAX_ARGS];
        let mut argv=[0usize;super::MAX_ARGS+1];
        for i in 0..stage.argc{
            let arg=span_text(p,stage.args[i]);
            strings[i][..arg.len()].copy_from_slice(arg.as_bytes());
            argv[i]=strings[i].as_ptr() as usize;
        }
        let dir=cwd();let current=cstr(&dir);
        let mut pwd=[0u8;134];pwd[..4].copy_from_slice(b"PWD=");
        pwd[4..4+current.len()].copy_from_slice(current.as_bytes());
        let env=[
            b"PATH=/usr/bin:/bin\0".as_ptr() as usize,b"HOME=/\0".as_ptr() as usize,
            b"LANG=C\0".as_ptr() as usize,b"TERM=dumb\0".as_ptr() as usize,
            b"SHELL=/usr/bin/terminator-rs\0".as_ptr() as usize,pwd.as_ptr() as usize,0];
        unsafe{syscall::syscall3(abi::MIRAGE_SYSCALL_EXECVE as usize,executable.as_ptr() as usize,argv.as_ptr() as usize,env.as_ptr() as usize);}
        child_error("exec: command failed\n")
    }
    fn pipeline(p:&super::Pipeline, jobs: &mut Jobs){
        let mut pipes=[[0usize;2];super::MAX_STAGES-1];
        let mut made=0;
        for i in 0..p.count-1{
            match pipe_pair(){Ok(pair)=>{pipes[i]=pair;made+=1;},Err(())=>{
                for pair in &pipes[..made]{for fd in pair{let _=syscall::close(*fd);}}
                error("pipe");return;
            }}
        }
        // Children wait on a gate until the entire process group and all pipe
        // endpoints exist. This avoids an early leader exit racing setpgid.
        let gate=match pipe_pair(){Ok(g)=>g,Err(())=>{
            for pair in &pipes[..made]{for fd in pair{let _=syscall::close(*fd);}}
            error("pipe");return;
        }};
        let mut children=[0isize;super::MAX_STAGES];let mut launched=0;
        let mut group=0usize;let mut failed=false;
        for i in 0..p.count{
            let pid=unsafe{syscall::syscall0(abi::MIRAGE_SYSCALL_FORK as usize)};
            if pid==0{
                let _=syscall::close(gate[1]);
                let mut byte=[0u8;1];
                loop{
                    match syscall::read_waitable(gate[0],&mut byte){
                        Ok(0)=>break,
                        Ok(_)=>continue,
                        Err(e) if syscall::read_retryable(e)=>syscall::yield_now(),
                        Err(_)=>child_error("pipeline: startup gate failed\n"),
                    }
                }
                let _=syscall::close(gate[0]);
                if i>0&&!dup_to(pipes[i-1][0],0){child_error("pipeline: stdin duplication failed\n");}
                if i+1<p.count&&!dup_to(pipes[i][1],1){child_error("pipeline: stdout duplication failed\n");}
                for pair in &pipes[..made]{for fd in pair{let _=syscall::close(*fd);}}
                let stage=&p.stages[i];
                for r in &stage.redirs[..stage.nr]{
                    if !apply_redirect(p,*r){child_error("pipeline: redirection failed\n");}
                }
                exec_stage(p,i);
            }
            if pid<0{failed=true;break;}
            children[launched]=pid;launched+=1;
            if group==0{group=pid as usize;}
            if call2(abi::MIRAGE_SYSCALL_SETPGID,pid as usize,group)<0{failed=true;break;}
        }
        let _=syscall::close(gate[0]);
        for pair in &pipes[..made]{for fd in pair{let _=syscall::close(*fd);}}
        if !failed && (!jobs.prepare(p.background) ||
            (!p.background && !terminal_group(group as i32))) { failed=true; }
        if failed {
            for pid in &children[..launched] { let _=call2(abi::MIRAGE_SYSCALL_KILL,*pid as usize,9); }
        }
        let _=syscall::close(gate[1]);
        if failed {
            for pid in &children[..launched] { let _=syscall::wait(*pid); }
            jobs.reclaim();
            error("pipeline");
        } else {
            jobs.launched(&children[..launched], p.background);
        }
    }
    fn command(line: &str, jobs: &mut Jobs) -> bool {
        let line = line.trim();
        jobs.refresh();
        match super::parse_pipeline(line){
            Ok(plan) if plan.special=>{pipeline(&plan, jobs);return true;},
            Err(())=>{out("shell: invalid or unsupported syntax\n");return true;},
            _=>{}
        }
        let split = line.find(char::is_whitespace).unwrap_or(line.len());
        let (cmd, tail) = line.split_at(split);
        let arg = tail.trim();
        match cmd {
            "" => {},
            "help" => out("help  clear  echo  pwd  cd  ls  cat  uname  id  pid  exit\nExternal commands: /usr/bin/NAME or NAME; quoted arguments, < > >> | and fd duplication supported.\nCtrl-C cancels input. Ctrl-Z stops a job. Use jobs, fg [group], bg [group], or a trailing &.\n"),
            "jobs" | "fg" | "bg" => jobs.builtin(cmd, arg),
            "clear" => clear(),
            "echo" => external(cmd, arg, jobs),
            "pwd" => { out(cstr(&cwd())); out("\n"); },
            "cd" => cd(if arg.is_empty() { "/" } else { arg }),
            "ls" if arg.starts_with('-') || arg.contains(char::is_whitespace) => external(cmd,arg,jobs),
            "ls" => ls(if arg.is_empty() { "." } else { arg }),
            "cat" if !arg.is_empty() => cat(arg),
            "cat" => out("usage: cat FILE\n"),
            "uname" if arg == "-a" => out("GNU/Mirage x86_64\n"),
            "uname" => out("Mirage\n"),
            "id" => { let _ = writeln!(Output, "uid={} euid={} gid={}", unsafe { syscall::syscall0(120) }, unsafe { syscall::syscall0(121) }, unsafe { syscall::syscall0(123) }); },
            "pid" => { let _ = writeln!(Output, "{}", syscall::getpid()); },
            "exit" => return false,
            _ => external(cmd, arg, jobs),
        }
        true
    }
    pub fn run() -> ! {
        out("TERMINATOR-RS [RUNNING]\nGNU/Mirage interactive console\nType 'help' for commands.\n\n");
        let mut line = Line::new();
        let mut jobs = Jobs::new();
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
                    if !command(line.text(), &mut jobs) { out("logout\n"); syscall::exit(0); }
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

#[cfg(test)]
#[test]
fn bounded_pipeline_parser_preserves_literal_operators(){
    let p=parse_pipeline("echo 'a|b' > /tmp/x | wc -c 2>&1").unwrap();
    assert!(p.special);assert_eq!(p.count,2);
    let a=p.stages[0].args[1];assert_eq!(&p.buf[a.0..a.1],b"a|b");
    assert_eq!(p.stages[0].redirs[0].kind,RedirectKind::Write);
    assert_eq!(p.stages[1].redirs[0].kind,RedirectKind::Dup(1));
    assert_eq!(p.stages[1].redirs[0].fd,2);
    assert!(!parse_pipeline("echo '>'").unwrap().special);
    assert!(parse_pipeline("echo >").is_err());
    assert!(parse_pipeline("echo | | wc").is_err());
    assert!(parse_pipeline("echo >> /tmp/x").is_ok());
}

#[cfg(test)]
#[path = "terminal/jobs.rs"]
mod jobs;

#[test]
fn background_operator_is_only_allowed_at_end_of_pipeline() {
    assert!(parse_pipeline("echo ok | echo x &  ").unwrap().background);
    assert!(!parse_pipeline("echo '&'").unwrap().background);
    assert!(parse_pipeline("echo x & echo y").is_err());
    assert!(parse_pipeline("echo &&").is_err());
}
