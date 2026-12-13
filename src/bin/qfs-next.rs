//! Hosted QFS v5 image exerciser. Never mounts a live kernel filesystem.
use std::{env, fs::{File,OpenOptions}, io::{self,Read,Write}, process::ExitCode};
use mirage::kernel::fs::{qfs_next::{Volume,Error},StdQfsBlockDevice};

fn main()->ExitCode{
    match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{eprintln!("qfs-next: {e}");ExitCode::FAILURE}}
}
fn number(s:&str)->Result<u64,String>{s.parse().map_err(|_|format!("invalid integer: {s}"))}
fn q<T>(r:Result<T,Error>)->Result<T,String>{r.map_err(|e|format!("{e:?}"))}
fn usage()->String{
    "qfs-next mkfs IMAGE BYTES | stat IMAGE PATH | mkdir IMAGE PATH | touch IMAGE PATH | rename IMAGE OLD NEW | extend IMAGE PATH BYTES | truncate IMAGE PATH BYTES | remove IMAGE PATH | write IMAGE PATH OFFSET HOSTFILE | read IMAGE PATH OFFSET LENGTH | check IMAGE".into()
}
fn run()->Result<(),String>{
    let a:Vec<String>=env::args().skip(1).collect();
    let cmd=a.first().ok_or_else(usage)?.as_str();let image=a.get(1).ok_or_else(usage)?;
    if cmd=="mkfs"{
        if a.len()!=3{return Err(usage());}
        let bytes=number(&a[2])?;
        if bytes%4096!=0||bytes<=64*1024*1024{return Err("size must be page-aligned and exceed 64 MiB".into());}
        let file=OpenOptions::new().read(true).write(true).create_new(true).open(image).map_err(|e|e.to_string())?;
        let d=StdQfsBlockDevice::create_sized(file,512,bytes/512).map_err(|e|format!("{e:?}"))?;
        let v=q(Volume::format(&d))?;println!("QFS v5 generation {}",v.generation());return Ok(());
    }
    let expected=match cmd{"check"=>2,"stat"|"mkdir"|"touch"|"remove"=>3,"rename"|"extend"|"truncate"=>4,"read"|"write"=>5,_=>return Err(usage())};
    if a.len()!=expected{return Err(usage());}
    let mutate=matches!(cmd,"mkdir"|"touch"|"rename"|"extend"|"truncate"|"remove"|"write");
    let file=OpenOptions::new().read(true).write(mutate).open(image).map_err(|e|e.to_string())?;
    let d=StdQfsBlockDevice::new(file).map_err(|e|format!("{e:?}"))?;
    let mut v=q(Volume::mount(&d))?;
    if cmd=="check"{println!("generation={} inodes={}",v.generation(),v.inode_count());return Ok(());}
    let path=a[2].as_bytes();
    match cmd{
        "stat"=>{let (size,pages,dir)=q(v.stat(path))?;println!("size={size} allocated_pages={pages} directory={dir}");}
        "mkdir"=>{q(v.transaction(|t|t.mkdir(path)))?;}
        "touch"=>{q(v.transaction(|t|t.create(path)))?;}
        "rename"=>q(v.transaction(|t|t.rename(path,a[3].as_bytes())))?,
        "extend"=>{let size=number(&a[3])?;q(v.transaction(|t|t.extend(path,size)))?;}
        "truncate"=>{let size=number(&a[3])?;q(v.transaction(|t|t.truncate(path,size)))?;}
        "remove"=>q(v.transaction(|t|t.remove(path)))?,
        "write"=>{
            let mut offset=number(&a[3])?;
            let mut source=File::open(&a[4]).map_err(|e|e.to_string())?;
            let mut b=vec![0;1024*1024];
            q(v.transaction(|t|{
                loop{
                    let n=source.read(&mut b).map_err(|_|Error::Io)?;
                    if n==0{break;}
                    t.write(path,offset,&b[..n])?;
                    offset=offset.checked_add(n as u64).ok_or(Error::Invalid)?;
                }
                Ok(())
            }))?;
        }
        "read"=>{
            let mut offset=number(&a[3])?;let mut remaining=number(&a[4])?;
            let mut b=vec![0;1024*1024];let mut out=io::stdout().lock();
            while remaining>0{
                let n=remaining.min(b.len() as u64) as usize;
                let n=q(v.read(path,offset,&mut b[..n]))?;
                if n==0{break;}
                out.write_all(&b[..n]).map_err(|e|e.to_string())?;
                offset=offset.checked_add(n as u64).ok_or("offset overflow")?;remaining-=n as u64;
            }
        }
        _=>unreachable!(),
    }
    Ok(())
}
