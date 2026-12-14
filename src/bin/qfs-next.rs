//! Hosted QFS v5 image exerciser. Never mounts a live kernel filesystem.
use std::{env, fs::{self,File,OpenOptions}, io::{self,Read,Write}, process::ExitCode,
    path::{Path,PathBuf},os::unix::{ffi::OsStrExt,fs::PermissionsExt}};
use mirage::kernel::fs::{qfs_next::{Volume,Error},StdQfsBlockDevice};

fn main()->ExitCode{
    match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{eprintln!("qfs-next: {e}");ExitCode::FAILURE}}
}
fn number(s:&str)->Result<u64,String>{s.parse().map_err(|_|format!("invalid integer: {s}"))}
fn q<T>(r:Result<T,Error>)->Result<T,String>{r.map_err(|e|format!("{e:?}"))}
fn usage()->String{
    "qfs-next mkfs IMAGE BYTES | stat IMAGE PATH | mkdir IMAGE PATH | touch IMAGE PATH | rename IMAGE OLD NEW | extend IMAGE PATH BYTES | truncate IMAGE PATH BYTES | remove IMAGE PATH | write IMAGE PATH OFFSET HOSTFILE | read IMAGE PATH OFFSET LENGTH | populate IMAGE DIRECTORY | check IMAGE".into()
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
    let expected=match cmd{"check"=>2,"stat"|"mkdir"|"touch"|"remove"=>3,"rename"|"extend"|"truncate"=>4,"populate"=>3,"read"|"write"=>5,_=>return Err(usage())};
    if a.len()!=expected{return Err(usage());}
    let mutate=matches!(cmd,"mkdir"|"touch"|"rename"|"extend"|"truncate"|"remove"|"write"|"populate");
    let file=OpenOptions::new().read(true).write(mutate).open(image).map_err(|e|e.to_string())?;
    let d=StdQfsBlockDevice::new(file).map_err(|e|format!("{e:?}"))?;
    let mut v=q(Volume::mount(&d))?;
    if cmd=="check"{println!("generation={} inodes={}",v.generation(),v.inode_count());return Ok(());}
    if cmd=="populate"{
        return populate(&mut v,Path::new(&a[2]));
    }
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

struct ImportEntry{source:PathBuf,path:Vec<u8>,dir:bool,mode:u16,size:u64}
fn collect_tree(root:&Path)->Result<Vec<ImportEntry>,String>{
    let meta=fs::symlink_metadata(root).map_err(|e|e.to_string())?;
    if !meta.is_dir(){return Err("populate source must be a real directory".into());}
    let mut stack=vec![root.to_path_buf()];
    let mut entries=Vec::new();
    // Visit each directory before its descendants. Sort for reproducible
    // inode allocation; paths use bytes, not lossy Unicode conversion.
    while let Some(source)=stack.pop(){
        let meta=fs::symlink_metadata(&source).map_err(|e|format!("{}: {e}",source.display()))?;
        if !meta.is_dir()&&!meta.is_file(){
            return Err(format!("Unsupported source object: {}",source.display()));
        }
        let rel=source.strip_prefix(root).map_err(|e|e.to_string())?;
        let mut path=vec![b'/'];path.extend_from_slice(rel.as_os_str().as_bytes());
        if path.len()>4096||path.split(|&b|b==b'/').any(|n|n.len()>255){
            return Err(format!("QFS v5 path exceeds format limits: {}",source.display()));
        }
        let dir=meta.is_dir();
        entries.push(ImportEntry{source:source.clone(),path,dir,
            mode:(meta.permissions().mode()&0o777) as u16,size:meta.len()});
        if dir{
            let mut children=fs::read_dir(&source).map_err(|e|e.to_string())?
                .map(|e|e.map(|e|e.path())).collect::<io::Result<Vec<_>>>().map_err(|e|e.to_string())?;
            children.sort_unstable();
            stack.extend(children.into_iter().rev());
        }
    }
    Ok(entries)
}
fn populate(v:&mut Volume<'_>,root:&Path)->Result<(),String>{
    if v.inode_count()!=1{return Err("populate requires a fresh empty v5 image".into());}
    let entries=collect_tree(root)?;
    let mut buf=vec![0;1024*1024];
    // One atomic catalog publication. If any read/write fails, do not
    // publish a partial tree. Rootfs ownership is intentionally 0:0;
    // copy ordinary permission bits, not host ownership or setid bits.
    q(v.transaction(|t|{
        for e in &entries{
            if e.path!=b"/"{
                if e.dir{t.mkdir(&e.path)?;}else{t.create(&e.path)?;}
            }
            t.set_permissions(&e.path,e.mode,0,0)?;
            if !e.dir{
                let mut f=File::open(&e.source).map_err(|_|Error::Io)?;
                let mut offset=0u64;
                loop{
                    let n=f.read(&mut buf).map_err(|_|Error::Io)?;
                    if n==0{break;}
                    t.write(&e.path,offset,&buf[..n])?;
                    offset=offset.checked_add(n as u64).ok_or(Error::Invalid)?;
                }
                if offset!=e.size{return Err(Error::Io);}
            }
        }
        Ok(())
    }))?;
    println!("Populated QFS v5: {} inodes, generation {}",v.inode_count(),v.generation());
    Ok(())
}
