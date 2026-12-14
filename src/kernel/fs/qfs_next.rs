//! Experimental QFS v5 engine. Not a VFS root backend yet.
//! All addresses and logical file offsets are 64-bit. Disk format is distinct
//! from v2-v4; the only publication point is an alternate checkpoint header.
extern crate alloc;
use self::alloc::{collections::{BTreeMap, BTreeSet}, vec::Vec};
use crate::kernel::device::BlockStorageDevice;

pub const PAGE: usize = 4096;
pub const NAME_MAX: usize = 255;
pub const PATH_MAX: usize = 4096;
pub const VERSION: u32 = 5;
const MAGIC: &[u8;8] = b"MIRQFS5\0";
const SLOT_PAGES: u64 = 8192;
const DATA_START: u64 = SLOT_PAGES * 2;
const BAND_PAGES: u64 = 16384;
const MAX_META: usize = (SLOT_PAGES as usize - 1)*PAGE;
const ROOT: u64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error { Io, Invalid, Corrupt, NoSpace, Exists, NotFound, NotDirectory, IsDirectory, NotEmpty, Uncertain }
type Result<T> = core::result::Result<T,Error>;

const fn crc_table()->[u32;256]{
    let mut table=[0;256];let mut i=0;
    while i<256{
        let mut c=i as u32;let mut j=0;
        while j<8{c=(c>>1)^(0x82f63b78&0u32.wrapping_sub(c&1));j+=1;}
        table[i]=c;i+=1;
    }
    table
}
const CRC_TABLE:[u32;256]=crc_table();
fn crc32c(b: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &v in b { crc = (crc>>8)^CRC_TABLE[((crc^v as u32)&255) as usize]; }
    !crc
}
fn put64(b: &mut Vec<u8>, v:u64) { b.extend_from_slice(&v.to_le_bytes()); }
fn get64(b:&[u8], p:usize)->Result<u64> {
    Ok(u64::from_le_bytes(b.get(p..p.checked_add(8).ok_or(Error::Corrupt)?)
        .ok_or(Error::Corrupt)?.try_into().map_err(|_|Error::Corrupt)?))
}
fn get32(b:&[u8], p:usize)->Result<u32> {
    Ok(u32::from_le_bytes(b.get(p..p.checked_add(4).ok_or(Error::Corrupt)?)
        .ok_or(Error::Corrupt)?.try_into().map_err(|_|Error::Corrupt)?))
}
struct Decoder<'a> { b:&'a [u8], p:usize }
impl<'a> Decoder<'a> {
    fn take(&mut self,n:usize)->Result<&'a [u8]> {
        let end=self.p.checked_add(n).ok_or(Error::Corrupt)?;
        let b=self.b.get(self.p..end).ok_or(Error::Corrupt)?;
        self.p=end; Ok(b)
    }
    fn u64(&mut self)->Result<u64>{Ok(u64::from_le_bytes(self.take(8)?.try_into().map_err(|_|Error::Corrupt)?))}
    fn byte(&mut self)->Result<u8>{Ok(self.take(1)?[0])}
}
fn valid_name(n:&[u8])->bool {
    !n.is_empty() && n.len()<=NAME_MAX && n!=b"." && n!=b".." &&
        !n.iter().any(|&v| v==0||v==b'/')
}
fn pages_for(size:u64)->u64 { size/PAGE as u64+u64::from(size%PAGE as u64!=0) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent { pub physical:u64, pub pages:u64 }
#[derive(Clone, Debug)]
struct Inode { directory:bool, size:u64, extents:BTreeMap<u64,Extent>, mode:u16, uid:u16, gid:u16 }
impl Inode {
    fn new(directory:bool)->Self{Self{directory,size:0,extents:BTreeMap::new(),
        mode:if directory{0o755}else{0o644},uid:0,gid:0}}
    fn page(&self,logical:u64)->Option<u64>{
        let (&start,e)=self.extents.range(..=logical).next_back()?;
        let delta=logical-start;
        if delta<e.pages { e.physical.checked_add(delta) } else { None }
    }
    // Replace a single logical page, preserving the surrounding extents.
    fn replace(&mut self,logical:u64,physical:u64){
        if let Some((&start,&e))=self.extents.range(..=logical).next_back(){
            let delta=logical-start;
            if delta<e.pages{
                self.extents.remove(&start);
                if delta>0 {self.extents.insert(start,Extent{physical:e.physical,pages:delta});}
                if delta+1<e.pages{self.extents.insert(logical+1,Extent{physical:e.physical+delta+1,pages:e.pages-delta-1});}
            }
        }
        let mut start=logical; let mut e=Extent{physical,pages:1};
        if let Some((&prev,&p))=self.extents.range(..logical).next_back(){
            if prev+p.pages==logical && p.physical+p.pages==physical{
                self.extents.remove(&prev); start=prev; e=Extent{physical:p.physical,pages:p.pages+1};
            }
        }
        if let Some(&next)=self.extents.get(&(logical+1)){
            if e.physical+e.pages==next.physical {
                self.extents.remove(&(logical+1)); e.pages+=next.pages;
            }
        }
        self.extents.insert(start,e);
    }
}
#[derive(Clone)]
struct Catalog {
    next:u64,
    inodes:BTreeMap<u64,Inode>,
    names:BTreeMap<(u64,Vec<u8>),u64>,
    parents:BTreeMap<u64,u64>,
}
impl Catalog {
    fn new()->Self{
        let mut inodes=BTreeMap::new();inodes.insert(ROOT,Inode::new(true));
        Self{next:ROOT+1,inodes,names:BTreeMap::new(),parents:BTreeMap::new()}
    }
    fn lookup(&self,path:&[u8])->Result<u64>{
        if path.first()!=Some(&b'/')||path.len()>PATH_MAX||path.contains(&0){return Err(Error::Invalid);}
        let mut id=ROOT;
        for n in path.split(|&v|v==b'/').filter(|n|!n.is_empty()){
            if !valid_name(n){return Err(Error::Invalid);}
            if !self.inodes.get(&id).ok_or(Error::Corrupt)?.directory{return Err(Error::NotDirectory);}
            id=*self.names.get(&(id,n.to_vec())).ok_or(Error::NotFound)?;
        }
        Ok(id)
    }
    fn parent(&self,path:&[u8])->Result<(u64,Vec<u8>)>{
        if path.len()>PATH_MAX||path.first()!=Some(&b'/'){return Err(Error::Invalid);}
        let split=path.iter().rposition(|&v|v==b'/').ok_or(Error::Invalid)?;
        let name=&path[split+1..];
        if !valid_name(name){return Err(Error::Invalid);}
        let parent=self.lookup(if split==0{b"/"}else{&path[..split]})?;
        if !self.inodes.get(&parent).ok_or(Error::Corrupt)?.directory{return Err(Error::NotDirectory);}
        Ok((parent,name.to_vec()))
    }
    fn create(&mut self,path:&[u8],directory:bool)->Result<u64>{
        let key=self.parent(path)?;
        if self.names.contains_key(&key){return Err(Error::Exists);}
        let id=self.next;self.next=id.checked_add(1).ok_or(Error::NoSpace)?;
        self.inodes.insert(id,Inode::new(directory));self.parents.insert(id,key.0);self.names.insert(key,id);Ok(id)
    }
    fn encode(&self)->Result<Vec<u8>>{
        let mut b=Vec::new();
        put64(&mut b,self.next);put64(&mut b,self.inodes.len() as u64);put64(&mut b,self.names.len() as u64);
        for (&id,i) in &self.inodes {
            put64(&mut b,id);b.push(u8::from(i.directory));put64(&mut b,i.size);put64(&mut b,i.extents.len() as u64);
            for (&logical,e) in &i.extents{put64(&mut b,logical);put64(&mut b,e.physical);put64(&mut b,e.pages);}
            if b.len()>MAX_META{return Err(Error::NoSpace);}
        }
        for ((parent,name),&id) in &self.names{
            put64(&mut b,*parent);put64(&mut b,id);b.push(name.len() as u8);b.extend_from_slice(name);
            if b.len()>MAX_META{return Err(Error::NoSpace);}
        }
        // Optional tagged extension after the original v5 catalog. Older
        // images have no trailer and retain conservative root-owned modes.
        // Old readers reject the extended catalog rather than ignore modes.
        b.extend_from_slice(b"Q5MODE01");
        for i in self.inodes.values(){
            b.extend_from_slice(&i.mode.to_le_bytes());
            b.extend_from_slice(&i.uid.to_le_bytes());
            b.extend_from_slice(&i.gid.to_le_bytes());
            if b.len()>MAX_META{return Err(Error::NoSpace);}
        }
        Ok(b)
    }
    fn decode(b:&[u8],total:u64)->Result<Self>{
        let mut d=Decoder{b,p:0};let next=d.u64()?;let ni=d.u64()?;let nn=d.u64()?;
        if ni==0||ni>b.len() as u64/25||nn!=ni-1{return Err(Error::Corrupt);}
        let mut inodes=BTreeMap::new();
        let mut used=Vec::new();
        for _ in 0..ni{
            let id=d.u64()?;let kind=d.byte()?;let size=d.u64()?;let ne=d.u64()?;
            if id==0||id>=next||kind>1||ne>b.len() as u64/24||(kind==1&&(size!=0||ne!=0)){return Err(Error::Corrupt);}
            let mut i=Inode::new(kind==1);i.size=size;
            let mut logical_end=0;
            for _ in 0..ne{
                let l=d.u64()?;let p=d.u64()?;let n=d.u64()?;
                let le=l.checked_add(n).ok_or(Error::Corrupt)?;
                let pe=p.checked_add(n).ok_or(Error::Corrupt)?;
                if n==0||l<logical_end||le>pages_for(size)||p<DATA_START||pe>total{return Err(Error::Corrupt);}
                logical_end=le;i.extents.insert(l,Extent{physical:p,pages:n});used.push((p,pe));
            }
            if inodes.insert(id,i).is_some(){return Err(Error::Corrupt);}
        }
        if !inodes.get(&ROOT).map_or(false,|i|i.directory){return Err(Error::Corrupt);}
        used.sort_unstable();
        if used.windows(2).any(|w|w[0].1>w[1].0){return Err(Error::Corrupt);}
        let mut names=BTreeMap::new();let mut parents=BTreeMap::new();
        for _ in 0..nn{
            let p=d.u64()?;let id=d.u64()?;let len=d.byte()? as usize;let name=d.take(len)?;
            if !valid_name(name)||!inodes.get(&p).map_or(false,|i|i.directory)||id==ROOT||!inodes.contains_key(&id)||
                parents.insert(id,p).is_some()||names.insert((p,name.to_vec()),id).is_some(){return Err(Error::Corrupt);}
        }
        // Memoized reachability avoids quadratic traversal of large directories.
        let mut rooted=BTreeSet::new();rooted.insert(ROOT);
        for &id in inodes.keys(){
            let mut chain=BTreeSet::new();let mut at=id;
            while !rooted.contains(&at){
                if !chain.insert(at){return Err(Error::Corrupt);}
                at=*parents.get(&at).ok_or(Error::Corrupt)?;
            }
            rooted.extend(chain);
        }
        if d.p!=b.len(){
            if d.take(8)?!=b"Q5MODE01"{return Err(Error::Corrupt);}
            for i in inodes.values_mut(){
                i.mode=u16::from_le_bytes(d.take(2)?.try_into().map_err(|_|Error::Corrupt)?);
                i.uid=u16::from_le_bytes(d.take(2)?.try_into().map_err(|_|Error::Corrupt)?);
                i.gid=u16::from_le_bytes(d.take(2)?.try_into().map_err(|_|Error::Corrupt)?);
                if i.mode&!0o777!=0{return Err(Error::Corrupt);}
            }
        }
        if d.p!=b.len(){return Err(Error::Corrupt);}
        Ok(Self{next,inodes,names,parents})
    }
    fn occupied(&self,out:&mut Vec<(u64,u64)>){
        for i in self.inodes.values(){for e in i.extents.values(){out.push((e.physical,e.physical+e.pages));}}
    }
}
struct FreeRuns(BTreeMap<u64,u64>);
impl FreeRuns{
    fn new(total:u64,current:&Catalog,previous:Option<&Catalog>)->Self{
        let mut used=Vec::new();current.occupied(&mut used);
        if let Some(p)=previous{p.occupied(&mut used);}
        used.sort_unstable();let mut free=BTreeMap::new();let mut at=DATA_START;
        for (s,e) in used{if s>at{free.insert(at,s);}at=at.max(e);}
        if at<total{free.insert(at,total);}Self(free)
    }
    // HPFS-inspired locality: prefer the file's last physical run, otherwise
    // its inode-derived band. Fall back to the next free run, then wrap.
    fn allocate(&mut self,hint:u64,want:u64)->Result<(u64,u64)>{
        let containing=self.0.range(..=hint).next_back().and_then(|(&s,&e)|if hint<e{Some((s,e,hint))}else{None});
        let (s,e,p)=containing.or_else(||self.0.range(hint..).next().map(|(&s,&e)|(s,e,s)))
            .or_else(||self.0.iter().next().map(|(&s,&e)|(s,e,s))).ok_or(Error::NoSpace)?;
        let n=want.min(e-p);
        self.0.remove(&s);if s<p{self.0.insert(s,p);}if p+n<e{self.0.insert(p+n,e);}Ok((p,n))
    }
}
fn total_pages(d:&dyn BlockStorageDevice)->Result<u64>{
    if d.sector_size()!=512||d.sector_count()%8!=0{return Err(Error::Invalid);}
    let n=d.sector_count()/8;
    if n<=DATA_START{return Err(Error::NoSpace);}Ok(n)
}
fn read_page(d:&dyn BlockStorageDevice,p:u64,b:&mut [u8;PAGE])->Result<()>{
    if p>=total_pages(d)?{return Err(Error::Corrupt);}
    if d.read_sectors(p*8,b).map_err(|_|Error::Io)?!=PAGE{return Err(Error::Io);}Ok(())
}
fn write_page(d:&dyn BlockStorageDevice,p:u64,b:&[u8;PAGE])->Result<()>{
    if p>=total_pages(d)?{return Err(Error::NoSpace);}
    if d.write_sectors(p*8,b).map_err(|_|Error::Io)?!=PAGE{return Err(Error::Io);}Ok(())
}
const IO_PAGES:u64=16;
fn transfer_bounds(d:&dyn BlockStorageDevice,p:u64,n:usize)->Result<()>{
    if n==0||n%PAGE!=0||n/PAGE>IO_PAGES as usize{return Err(Error::Invalid);}
    if p.checked_add((n/PAGE) as u64).ok_or(Error::Invalid)?>total_pages(d)?{return Err(Error::Corrupt);}
    Ok(())
}
fn read_run(d:&dyn BlockStorageDevice,p:u64,b:&mut [u8])->Result<()>{
    transfer_bounds(d,p,b.len())?;
    if d.read_sectors(p*8,b).map_err(|_|Error::Io)?!=b.len(){return Err(Error::Io);}Ok(())
}
fn write_run(d:&dyn BlockStorageDevice,p:u64,b:&[u8])->Result<()>{
    transfer_bounds(d,p,b.len())?;
    if d.write_sectors(p*8,b).map_err(|_|Error::Io)?!=b.len(){return Err(Error::Io);}Ok(())
}
fn flush(d:&dyn BlockStorageDevice)->Result<()>{d.flush().map_err(|_|Error::Io)}
fn checkpoint(d:&dyn BlockStorageDevice,slot:u64,generation:u64,body:&[u8])->Result<()>{
    let base=slot*SLOT_PAGES;
    let full=body.len()/PAGE*PAGE;
    for (idx,chunk) in body[..full].chunks(IO_PAGES as usize*PAGE).enumerate(){
        write_run(d,base+1+idx as u64*IO_PAGES,chunk)?;
    }
    if full<body.len(){
        let mut page=[0;PAGE];page[..body.len()-full].copy_from_slice(&body[full..]);
        write_page(d,base+1+(full/PAGE) as u64,&page)?;
    }
    // Data and catalog must be durable before the new root becomes visible.
    flush(d)?;
    let mut h=[0;PAGE];h[..8].copy_from_slice(MAGIC);
    h[8..12].copy_from_slice(&VERSION.to_le_bytes());
    h[16..24].copy_from_slice(&generation.to_le_bytes());
    h[24..32].copy_from_slice(&total_pages(d)?.to_le_bytes());
    h[32..40].copy_from_slice(&(body.len() as u64).to_le_bytes());
    h[40..44].copy_from_slice(&crc32c(body).to_le_bytes());
    let sum=crc32c(&h[..44]);h[44..48].copy_from_slice(&sum.to_le_bytes());
    write_page(d,base,&h)?;flush(d)
}
fn read_checkpoint(d:&dyn BlockStorageDevice,slot:u64)->Result<(u64,Catalog)>{
    let base=slot*SLOT_PAGES;let mut page=[0;PAGE];read_page(d,base,&mut page)?;
    if &page[..8]!=MAGIC||get32(&page,8)?!=VERSION||get32(&page,44)?!=crc32c(&page[..44])||
        get64(&page,24)?!=total_pages(d)?{return Err(Error::Corrupt);}
    let g=get64(&page,16)?;let n=get64(&page,32)?;let sum=get32(&page,40)?;
    if g==0||n<24||n>MAX_META as u64{return Err(Error::Corrupt);}
    let mut b=Vec::new();b.try_reserve_exact(n as usize).map_err(|_|Error::NoSpace)?;
    for i in 0..pages_for(n){
        read_page(d,base+1+i,&mut page)?;
        let count=(n as usize-b.len()).min(PAGE);b.extend_from_slice(&page[..count]);
    }
    if crc32c(&b)!=sum{return Err(Error::Corrupt);}
    Ok((g,Catalog::decode(&b,total_pages(d)?)?))
}
pub struct Volume<'a>{
    device:&'a dyn BlockStorageDevice,
    current:Catalog, previous:Option<Catalog>, slot:u64, generation:u64, uncertain:bool,
}
impl<'a> Volume<'a>{
    /// Only blank header pages are accepted. Use a fresh, disposable image.
    pub fn format(device:&'a dyn BlockStorageDevice)->Result<Self>{
        total_pages(device)?;let mut page=[0;PAGE];
        for slot in 0..2{read_page(device,slot*SLOT_PAGES,&mut page)?;if page.iter().any(|&v|v!=0){return Err(Error::Exists);}}
        let current=Catalog::new();checkpoint(device,0,1,&current.encode()?)?;
        Ok(Self{device,current,previous:None,slot:0,generation:1,uncertain:false})
    }
    pub fn mount(device:&'a dyn BlockStorageDevice)->Result<Self>{
        total_pages(device)?;
        let a=read_checkpoint(device,0);let b=read_checkpoint(device,1);
        let (slot,generation,current,previous)=match (a,b){
            (Ok((ga,a)),Ok((gb,b))) if ga>gb && ga-gb==1=>(0,ga,a,Some(b)),
            (Ok((ga,a)),Ok((gb,b))) if gb>ga && gb-ga==1=>(1,gb,b,Some(a)),
            (Ok((g,c)),Err(Error::Corrupt))=>(0,g,c,None),
            (Err(Error::Corrupt),Ok((g,c)))=>(1,g,c,None),
            (Err(Error::Io),_)|(_,Err(Error::Io))=>return Err(Error::Io),
            (Err(Error::NoSpace),_)|(_,Err(Error::NoSpace))=>return Err(Error::NoSpace),
            _=>return Err(Error::Corrupt),
        };
        Ok(Self{device,current,previous,slot,generation,uncertain:false})
    }
    pub fn generation(&self)->u64{self.generation}
    pub fn inode_count(&self)->usize{self.current.inodes.len()}
    pub fn stat(&self,path:&[u8])->Result<(u64,u64,bool)>{
        if self.uncertain{return Err(Error::Uncertain);}
        let id=self.current.lookup(path)?;let i=self.current.inodes.get(&id).ok_or(Error::Corrupt)?;
        Ok((i.size,i.extents.values().map(|e|e.pages).sum(),i.directory))
    }
    pub fn read(&self,path:&[u8],offset:u64,out:&mut [u8])->Result<usize>{
        if self.uncertain{return Err(Error::Uncertain);}
        let id=self.current.lookup(path)?;
        self.read_inode(id,offset,out)
    }
    fn read_inode(&self,id:u64,offset:u64,out:&mut [u8])->Result<usize>{
        if self.uncertain{return Err(Error::Uncertain);}
        let i=self.current.inodes.get(&id).ok_or(Error::NotFound)?;
        if i.directory{return Err(Error::IsDirectory);}
        if offset>=i.size{return Ok(0);}
        let n=out.len().min((i.size-offset).min(usize::MAX as u64) as usize);
        let mut pos=0;
        while pos<n{
            let at=offset+pos as u64;let within=(at%PAGE as u64) as usize;
            let logical=at/PAGE as u64;
            if within==0 && n-pos>=PAGE {
                if let Some((&start,e))=i.extents.range(..=logical).next_back(){
                    let delta=logical-start;
                    if delta<e.pages {
                        let pages=(e.pages-delta).min(IO_PAGES).min(((n-pos)/PAGE) as u64);
                        let count=pages as usize*PAGE;
                        read_run(self.device,e.physical+delta,&mut out[pos..pos+count])?;
                        pos+=count;continue;
                    }
                }
                let next=i.extents.range(logical..).next().map(|(&start,_)|start).unwrap_or(u64::MAX);
                let pages=(next-logical).min(((n-pos)/PAGE) as u64);
                if pages>0{let count=pages as usize*PAGE;out[pos..pos+count].fill(0);pos+=count;continue;}
            }
            let count=(PAGE-within).min(n-pos);
            if let Some(p)=i.page(logical){let mut page=[0;PAGE];read_page(self.device,p,&mut page)?;out[pos..pos+count].copy_from_slice(&page[within..within+count]);}
            else{out[pos..pos+count].fill(0);}
            pos+=count;
        }
        Ok(n)
    }
    /// One writer; caller must serialize access to this device. A failed
    /// publication requires remount, since a flush error can be ambiguous.
    pub fn transaction<T>(&mut self,f:impl FnOnce(&mut Transaction<'_>)->Result<T>)->Result<T>{
        if self.uncertain{return Err(Error::Uncertain);}
        let total=total_pages(self.device)?;
        let mut tx=Transaction{device:self.device,catalog:self.current.clone(),
            free:FreeRuns::new(total,&self.current,self.previous.as_ref()),total,failed:false};
        let result=f(&mut tx)?;
        if tx.failed{return Err(Error::Io);}
        let generation=self.generation.checked_add(1).ok_or(Error::NoSpace)?;
        let slot=1-self.slot;
        // Encoding errors are reported before any checkpoint modification.
        let body=tx.catalog.encode()?;
        if checkpoint(self.device,slot,generation,&body).is_err(){
            self.uncertain=true;return Err(Error::Uncertain);
        }
        self.previous=Some(core::mem::replace(&mut self.current,tx.catalog));
        self.slot=slot;self.generation=generation;Ok(result)
    }
}
/// Read-only experimental VFS adapter. Owns the mounted checkpoint and
/// exposes only immutable files. No fabricated executable or writable modes.
/// Until persistent POSIX metadata and expanded dirent ABI exist, mount only
/// disposable test media; do not select it as the system root.
pub struct ReadOnlyVfs<'a>{volume:Volume<'a>}
impl<'a> ReadOnlyVfs<'a>{
    pub fn mount(device:&'a dyn BlockStorageDevice)->Result<Self>{
        Ok(Self{volume:Volume::mount(device)?})
    }
    fn metadata(&self,id:u64)->core::result::Result<super::InodeMetadata,super::VfsError>{
        let i=self.volume.current.inodes.get(&id).ok_or(super::VfsError::NotFound)?;
        let kind=if i.directory{super::InodeKind::Directory}else{super::InodeKind::RegularFile};
        let mode=if i.directory{0o555}else{0o444};
        Ok(super::InodeMetadata::new(super::InodeId::new(id),kind,i.size,
            super::Permissions::new(mode,0,0)))
    }
}
fn vfs_error(e:Error)->super::VfsError{
    use super::VfsError as V;
    match e{
        Error::Io|Error::Uncertain=>V::Io,Error::Invalid=>V::InvalidArgument,
        Error::Corrupt=>V::CorruptFilesystem,Error::NoSpace=>V::NoSpace,
        Error::Exists=>V::AlreadyExists,Error::NotFound=>V::NotFound,
        Error::NotDirectory=>V::NotDirectory,Error::IsDirectory=>V::IsDirectory,
        Error::NotEmpty=>V::Busy,
    }
}
impl super::FileSystem for ReadOnlyVfs<'_>{
    fn root_inode(&self)->super::InodeId{super::InodeId::new(ROOT)}
    fn super_block(&self)->super::SuperBlock{
        let total=total_pages(self.volume.device).unwrap_or(0);
        let free=FreeRuns::new(total,&self.volume.current,self.volume.previous.as_ref());
        super::SuperBlock{device:0,block_size:PAGE as u32,total_blocks:total,
            free_blocks:free.0.iter().map(|(&s,&e)|e-s).sum(),
            root:self.root_inode(),read_only:true}
    }
    fn lookup(&self,path:super::Path<'_>)->core::result::Result<super::InodeMetadata,super::VfsError>{
        let id=self.volume.current.lookup(path.as_str().as_bytes()).map_err(vfs_error)?;
        self.metadata(id)
    }
    fn lookup_inode(&self,id:super::InodeId)->core::result::Result<super::InodeMetadata,super::VfsError>{
        self.metadata(id.raw())
    }
    fn open(&self,path:super::Path<'_>,flags:super::OpenFlags,credentials:super::FsCredentials)
        ->core::result::Result<super::File,super::VfsError>{
        use super::{OpenFlags as F,VfsError as V};
        if flags.access_mode().can_write()||flags.contains(F::CREATE)||flags.contains(F::TRUNCATE)
            ||flags.contains(F::APPEND){return Err(V::ReadOnly);}
        let m=self.lookup(path)?;
        if flags.contains(F::DIRECTORY)&&m.kind!=super::InodeKind::Directory{return Err(V::NotDirectory);}
        if !m.permissions.allows(credentials,super::AccessMode::Read){return Err(V::PermissionDenied);}
        Ok(super::File::with_flags(m.id,flags).with_path(path))
    }
    fn pread(&self,file:&super::File,out:&mut [u8],offset:u64)->core::result::Result<usize,super::VfsError>{
        if !file.mode().can_read(){return Err(super::VfsError::PermissionDenied);}
        self.volume.read_inode(file.inode().raw(),offset,out).map_err(vfs_error)
    }
    fn pwrite(&self,_:&super::File,_:&[u8],_:u64)->core::result::Result<usize,super::VfsError>{
        Err(super::VfsError::ReadOnly)
    }
    fn readdir(&self,path:super::Path<'_>,offset:usize,entries:&mut [super::DirEntry])
        ->core::result::Result<usize,super::VfsError>{
        let m=self.lookup(path)?;self.readdir_inode(m.id,offset,entries)
    }
    fn readdir_inode(&self,id:super::InodeId,offset:usize,entries:&mut [super::DirEntry])
        ->core::result::Result<usize,super::VfsError>{
        if self.metadata(id.raw())?.kind!=super::InodeKind::Directory{return Err(super::VfsError::NotDirectory);}
        let mut n=0;
        for ((parent,name),child) in self.volume.current.names.range((id.raw(),Vec::new())..)
            .take_while(|((p,_),_)|*p==id.raw()).skip(offset).take(entries.len()){
            debug_assert_eq!(*parent,id.raw());
            // Legacy VFS/dirent is still limited to UTF-8 and 32 bytes.
            // Fail visibly rather than truncate names or invent aliases.
            let name=core::str::from_utf8(name).map_err(|_|super::VfsError::InvalidInput)?;
            let child=super::InodeId::new(*child);
            entries[n]=super::DirEntry::new(child,self.metadata(child.raw())?.kind,name)?;
            n+=1;
        }
        Ok(n)
    }
}


use super::{FileSystem,File,InodeId,InodeKind,InodeMetadata,Permissions,FsCredentials,
    AccessMode,OpenFlags,Path,DirEntry,SuperBlock,VfsError};
use crate::kernel::sync::SpinLock;
type VResult<T>=core::result::Result<T,VfsError>;

/// Experimental writable VFS adapter. Serialize the entire COW transaction,
/// including append offset selection and publication. No live root hookup.
/// One adapter must exclusively own its device; no concurrent host mounts.
pub struct WritableVfs<'a>{state:SpinLock<WritableState<'a>>}
struct WritableState<'a>{volume:Volume<'a>,opens:BTreeMap<u64,usize>}
impl<'a> WritableVfs<'a>{
    pub fn mount(device:&'a dyn BlockStorageDevice)->Result<Self>{
        Ok(Self{state:SpinLock::new(WritableState{volume:Volume::mount(device)?,opens:BTreeMap::new()})})
    }
}
impl WritableState<'_>{
    fn ready(&self)->VResult<()>{
        if self.volume.uncertain{Err(VfsError::Io)}else{Ok(())}
    }
    fn meta(&self,id:u64)->VResult<InodeMetadata>{
        self.ready()?;
        let i=self.volume.current.inodes.get(&id).ok_or(VfsError::NotFound)?;
        Ok(InodeMetadata::new(InodeId::new(id),
            if i.directory{InodeKind::Directory}else{InodeKind::RegularFile},
            i.size,Permissions::new(i.mode,i.uid,i.gid)))
    }
    fn resolve(&self,p:Path<'_>)->VResult<u64>{
        self.ready()?;
        self.volume.current.lookup(p.as_str().as_bytes()).map_err(vfs_error)
    }
    // Validate search permissions in every ancestor. Call for operations
    // carrying credentials; trait lookup itself has no credential argument.
    fn search(&self,mut id:u64,c:FsCredentials)->VResult<()>{
        while id!=ROOT{
            id=*self.volume.current.parents.get(&id).ok_or(VfsError::CorruptFilesystem)?;
            if !self.meta(id)?.permissions.allows(c,AccessMode::Execute){return Err(VfsError::PermissionDenied);}
        }
        Ok(())
    }
    fn parent_write(&self,p:Path<'_>,c:FsCredentials)->VResult<()>{
        self.ready()?;
        let (id,_)=self.volume.current.parent(p.as_str().as_bytes()).map_err(vfs_error)?;
        self.search(id,c)?;
        let m=self.meta(id)?;
        if !m.permissions.allows(c,AccessMode::Write)||!m.permissions.allows(c,AccessMode::Execute){
            return Err(VfsError::PermissionDenied);
        }
        Ok(())
    }
    fn open_id(&self,id:u64)->VResult<()>{
        if self.opens.contains_key(&id){Ok(())}else{Err(VfsError::InvalidHandle)}
    }
    fn remove(&mut self,p:Path<'_>,dir:bool,c:FsCredentials)->VResult<()>{
        self.parent_write(p,c)?;
        let id=self.resolve(p)?;
        if id==ROOT{return Err(VfsError::Busy);}
        if (self.meta(id)?.kind==InodeKind::Directory)!=dir{
            return Err(if dir{VfsError::NotDirectory}else{VfsError::IsDirectory});
        }
        // Until open-unlink lifetime tracking is integrated with the
        // descriptor table, reject deletion of an open inode explicitly.
        if self.opens.contains_key(&id){return Err(VfsError::Busy);}
        self.volume.transaction(|t|t.remove(p.as_str().as_bytes())).map_err(vfs_error)
    }
    fn entries(&self,id:u64,offset:usize,entries:&mut [DirEntry])->VResult<usize>{
        if self.meta(id)?.kind!=InodeKind::Directory{return Err(VfsError::NotDirectory);}
        let mut n=0;
        for ((_,name),child) in self.volume.current.names.range((id,Vec::new())..)
            .take_while(|((p,_),_)|*p==id).skip(offset).take(entries.len()){
            let name=core::str::from_utf8(name).map_err(|_|VfsError::InvalidInput)?;
            let m=self.meta(*child)?;
            entries[n]=DirEntry::new(m.id,m.kind,name)?;n+=1;
        }
        Ok(n)
    }
}
impl FileSystem for WritableVfs<'_>{
    fn root_inode(&self)->InodeId{InodeId::ROOT}
    fn super_block(&self)->SuperBlock{
        let s=self.state.lock();
        let total=total_pages(s.volume.device).unwrap_or(0);
        let free=FreeRuns::new(total,&s.volume.current,s.volume.previous.as_ref());
        SuperBlock{device:0,block_size:PAGE as u32,total_blocks:total,
            free_blocks:if s.volume.uncertain{0}else{free.0.iter().map(|(&a,&b)|b-a).sum()},
            root:InodeId::ROOT,read_only:s.volume.uncertain}
    }
    fn lookup(&self,p:Path<'_>)->VResult<InodeMetadata>{
        let s=self.state.lock();s.meta(s.resolve(p)?)
    }
    fn lookup_inode(&self,id:InodeId)->VResult<InodeMetadata>{self.state.lock().meta(id.raw())}
    fn open(&self,p:Path<'_>,flags:OpenFlags,c:FsCredentials)->VResult<File>{
        self.open_with_mode(p,flags,Permissions::new(0o666,c.uid,c.gid),c)
    }
    fn open_with_mode(&self,p:Path<'_>,flags:OpenFlags,mode:Permissions,c:FsCredentials)->VResult<File>{
        let mut s=self.state.lock();s.ready()?;
        let access=match flags.access_mode(){
            super::FileMode::ReadOnly=>AccessMode::Read,
            super::FileMode::WriteOnly=>AccessMode::Write,
            super::FileMode::ReadWrite=>AccessMode::ReadWrite,
        };
        if flags.contains(OpenFlags::TRUNCATE)&&!flags.access_mode().can_write(){return Err(VfsError::InvalidArgument);}
        let id=match s.resolve(p){
            Ok(id)=>{
                s.search(id,c)?;
                if flags.contains(OpenFlags::CREATE)&&flags.contains(OpenFlags::EXCLUSIVE){return Err(VfsError::AlreadyExists);}
                let m=s.meta(id)?;
                if flags.contains(OpenFlags::DIRECTORY)&&m.kind!=InodeKind::Directory{return Err(VfsError::NotDirectory);}
                if m.kind==InodeKind::Directory&&flags.access_mode().can_write(){return Err(VfsError::IsDirectory);}
                if !m.permissions.allows(c,access){return Err(VfsError::PermissionDenied);}
                if s.opens.get(&id)==Some(&usize::MAX){return Err(VfsError::Busy);}
                if flags.contains(OpenFlags::TRUNCATE){
                    s.volume.transaction(|t|t.truncate_inode(id,0)).map_err(vfs_error)?;
                }
                id
            }
            Err(VfsError::NotFound) if flags.contains(OpenFlags::CREATE)=>{
                if flags.contains(OpenFlags::DIRECTORY){return Err(VfsError::NotDirectory);}
                s.parent_write(p,c)?;
                s.volume.transaction(|t|{
                    let id=t.create(p.as_str().as_bytes())?;
                    t.set_inode_permissions(id,mode.bits(),c.uid,c.gid)?;Ok(id)
                }).map_err(vfs_error)?
            }
            Err(e)=>return Err(e),
        };
        *s.opens.entry(id).or_insert(0)+=1;
        Ok(File::with_flags(InodeId::new(id),flags).with_path(p))
    }
    fn close(&self,file:File)->VResult<()>{
        let mut s=self.state.lock();let id=file.inode().raw();
        let refs=s.opens.get_mut(&id).ok_or(VfsError::InvalidHandle)?;
        *refs-=1;if *refs==0{s.opens.remove(&id);}Ok(())
    }
    fn pread(&self,file:&File,out:&mut [u8],offset:u64)->VResult<usize>{
        let s=self.state.lock();s.open_id(file.inode().raw())?;
        if !file.mode().can_read(){return Err(VfsError::PermissionDenied);}
        s.volume.read_inode(file.inode().raw(),offset,out).map_err(vfs_error)
    }
    fn pwrite(&self,file:&File,data:&[u8],offset:u64)->VResult<usize>{
        let mut s=self.state.lock();let id=file.inode().raw();s.open_id(id)?;
        if !file.mode().can_write(){return Err(VfsError::PermissionDenied);}
        s.volume.transaction(|t|t.write_inode(id,offset,data)).map_err(vfs_error)
    }
    fn write(&self,file:&mut File,data:&[u8])->VResult<usize>{
        let mut s=self.state.lock();let id=file.inode().raw();s.open_id(id)?;
        if !file.mode().can_write(){return Err(VfsError::PermissionDenied);}
        let offset=if file.is_append(){s.meta(id)?.size}else{file.cursor()};
        let n=s.volume.transaction(|t|t.write_inode(id,offset,data)).map_err(vfs_error)?;
        file.seek(offset+n as u64);Ok(n)
    }
    fn mkdir(&self,p:Path<'_>,mode:Permissions,c:FsCredentials)->VResult<()>{
        let mut s=self.state.lock();s.parent_write(p,c)?;
        s.volume.transaction(|t|{
            let id=t.mkdir(p.as_str().as_bytes())?;
            t.set_inode_permissions(id,mode.bits(),c.uid,c.gid)
        }).map_err(vfs_error)
    }
    fn unlink(&self,p:Path<'_>,c:FsCredentials)->VResult<()>{self.state.lock().remove(p,false,c)}
    fn rmdir(&self,p:Path<'_>,c:FsCredentials)->VResult<()>{self.state.lock().remove(p,true,c)}
    fn rename(&self,old:Path<'_>,new:Path<'_>,c:FsCredentials)->VResult<()>{
        let mut s=self.state.lock();s.parent_write(old,c)?;s.parent_write(new,c)?;
        s.volume.transaction(|t|t.rename(old.as_str().as_bytes(),new.as_str().as_bytes())).map_err(vfs_error)
    }
    fn truncate(&self,p:Path<'_>,size:u64,c:FsCredentials)->VResult<()>{
        let mut s=self.state.lock();let id=s.resolve(p)?;s.search(id,c)?;
        if !s.meta(id)?.permissions.allows(c,AccessMode::Write){return Err(VfsError::PermissionDenied);}
        s.volume.transaction(|t|t.truncate_inode(id,size)).map_err(vfs_error)
    }
    fn ftruncate(&self,f:&File,size:u64,_:FsCredentials)->VResult<()>{
        let mut s=self.state.lock();let id=f.inode().raw();s.open_id(id)?;
        if !f.mode().can_write(){return Err(VfsError::PermissionDenied);}
        s.volume.transaction(|t|t.truncate_inode(id,size)).map_err(vfs_error)
    }
    fn chmod(&self,p:Path<'_>,mode:u16,c:FsCredentials)->VResult<()>{
        let mut s=self.state.lock();let id=s.resolve(p)?;s.search(id,c)?;
        let m=s.meta(id)?;
        if !c.is_kernel&&c.uid!=0&&c.uid!=m.permissions.owner(){return Err(VfsError::PermissionDenied);}
        s.volume.transaction(|t|t.set_inode_permissions(id,mode,m.permissions.owner(),m.permissions.group())).map_err(vfs_error)
    }
    fn fsync(&self,f:&File)->VResult<()>{
        let s=self.state.lock();s.ready()?;s.open_id(f.inode().raw())?;
        flush(s.volume.device).map_err(vfs_error)
    }
    fn readdir(&self,p:Path<'_>,off:usize,entries:&mut [DirEntry])->VResult<usize>{
        let s=self.state.lock();s.entries(s.resolve(p)?,off,entries)
    }
    fn readdir_inode(&self,id:InodeId,off:usize,entries:&mut [DirEntry])->VResult<usize>{
        self.state.lock().entries(id.raw(),off,entries)
    }
}

pub struct Transaction<'a>{device:&'a dyn BlockStorageDevice,catalog:Catalog,free:FreeRuns,total:u64,failed:bool}
impl Transaction<'_>{
    pub fn set_permissions(&mut self,path:&[u8],mode:u16,uid:u16,gid:u16)->Result<()>{
        let id=self.catalog.lookup(path)?;
        self.set_inode_permissions(id,mode,uid,gid)
    }
    fn set_inode_permissions(&mut self,id:u64,mode:u16,uid:u16,gid:u16)->Result<()>{
        if mode&!0o777!=0{return Err(Error::Invalid);}
        let i=self.catalog.inodes.get_mut(&id).ok_or(Error::NotFound)?;
        i.mode=mode;i.uid=uid;i.gid=gid;Ok(())
    }
    pub fn mkdir(&mut self,path:&[u8])->Result<u64>{self.catalog.create(path,true)}
    pub fn create(&mut self,path:&[u8])->Result<u64>{self.catalog.create(path,false)}
    /// No replacement or hard links in this first engine. Directory moves
    /// are checked for cycles, and preserve the stable inode identity.
    pub fn rename(&mut self,old:&[u8],new:&[u8])->Result<()>{
        let old=self.catalog.parent(old)?;let new=self.catalog.parent(new)?;
        let id=*self.catalog.names.get(&old).ok_or(Error::NotFound)?;
        if old==new{return Ok(());}
        if self.catalog.names.contains_key(&new){return Err(Error::Exists);}
        let mut at=new.0;
        while at!=ROOT{
            if at==id{return Err(Error::Invalid);}
            at=*self.catalog.parents.get(&at).ok_or(Error::Corrupt)?;
        }
        self.catalog.names.remove(&old);self.catalog.parents.insert(id,new.0);self.catalog.names.insert(new,id);Ok(())
    }
    /// Remove a file or an empty directory. Older checkpoint pages remain
    /// protected until their generation is retired. No open handles yet.
    pub fn remove(&mut self,path:&[u8])->Result<()>{
        let key=self.catalog.parent(path)?;
        let id=*self.catalog.names.get(&key).ok_or(Error::NotFound)?;
        if self.catalog.inodes.get(&id).ok_or(Error::Corrupt)?.directory &&
            self.catalog.names.range((id,Vec::new())..).next().map_or(false,|((p,_),_)|*p==id){
            return Err(Error::NotEmpty);
        }
        self.catalog.names.remove(&key);self.catalog.parents.remove(&id);
        self.catalog.inodes.remove(&id);Ok(())
    }
    /// Shrink or sparsely extend. COW the last partial page when shrinking,
    /// so subsequent extension never exposes bytes beyond the truncated EOF.
    pub fn truncate(&mut self,path:&[u8],size:u64)->Result<()>{
        let id=self.catalog.lookup(path)?;
        self.truncate_inode(id,size)
    }
    fn truncate_inode(&mut self,id:u64,size:u64)->Result<()>{
        let result=self.truncate_inner(id,size);
        if result.is_err(){self.failed=true;}result
    }
    fn truncate_inner(&mut self,id:u64,size:u64)->Result<()>{
        let i=self.catalog.inodes.get_mut(&id).ok_or(Error::NotFound)?;
        if i.directory{return Err(Error::IsDirectory);}
        if size<i.size{
            let limit=pages_for(size);
            i.extents.retain(|&l,e|{
                if l>=limit{return false;}
                e.pages=e.pages.min(limit-l);true
            });
            let tail=(size%PAGE as u64) as usize;
            if tail!=0{
                let logical=size/PAGE as u64;
                if let Some(old)=i.page(logical){
                    let mut page=[0;PAGE];read_page(self.device,old,&mut page)?;
                    page[tail..].fill(0);
                    let (p,_)=self.free.allocate(old,1)?;
                    write_page(self.device,p,&page)?;i.replace(logical,p);
                }
            }
        }
        i.size=size;Ok(())
    }
    /// Extend a file logically, without allocating holes.
    pub fn extend(&mut self,path:&[u8],size:u64)->Result<()>{
        let id=self.catalog.lookup(path)?;let i=self.catalog.inodes.get_mut(&id).ok_or(Error::Corrupt)?;
        if i.directory{return Err(Error::IsDirectory);}
        if size<i.size{return Err(Error::Invalid);}i.size=size;Ok(())
    }
    pub fn write(&mut self,path:&[u8],offset:u64,data:&[u8])->Result<usize>{
        let id=self.catalog.lookup(path)?;
        self.write_inode(id,offset,data)
    }
    fn write_inode(&mut self,id:u64,offset:u64,data:&[u8])->Result<usize>{
        let result=self.write_inner(id,offset,data);
        if result.is_err(){self.failed=true;}result
    }
    fn write_inner(&mut self,id:u64,offset:u64,data:&[u8])->Result<usize>{
        let end=offset.checked_add(data.len() as u64).ok_or(Error::Invalid)?;
        let i=self.catalog.inodes.get_mut(&id).ok_or(Error::NotFound)?;
        if i.directory{return Err(Error::IsDirectory);}
        if data.is_empty(){return Ok(0);}
        let mut pos=0;
        while pos<data.len(){
            let at=offset+pos as u64;let logical=at/PAGE as u64;
            let within=(at%PAGE as u64) as usize;let count=(PAGE-within).min(data.len()-pos);
            let bands=(self.total-DATA_START-1)/BAND_PAGES+1;
            let default=DATA_START+(id%bands)*BAND_PAGES;
            let hint=i.extents.range(..=logical).next_back().map(|(_,e)|e.physical+e.pages).unwrap_or(default);
            if within==0 && data.len()-pos>=PAGE {
                let want=(((data.len()-pos)/PAGE) as u64).min(IO_PAGES);
                let (p,pages)=self.free.allocate(hint,want)?;
                let bytes=pages as usize*PAGE;
                write_run(self.device,p,&data[pos..pos+bytes])?;
                for k in 0..pages{i.replace(logical+k,p+k);}
                pos+=bytes;continue;
            }
            let mut page=[0;PAGE];
            if let Some(p)=i.page(logical){read_page(self.device,p,&mut page)?;}
            page[within..within+count].copy_from_slice(&data[pos..pos+count]);
            let (p,_)=self.free.allocate(hint,1)?;
            write_page(self.device,p,&page)?;i.replace(logical,p);pos+=count;
        }
        i.size=i.size.max(end);Ok(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::{Cell,RefCell};
    use crate::kernel::device::DeviceError;
    struct Disk { pages:RefCell<BTreeMap<u64,[u8;PAGE]>>, fail_flush:Cell<bool> }
    impl Disk{fn new()->Self{Self{pages:RefCell::new(BTreeMap::new()),fail_flush:Cell::new(false)}}}
    impl BlockStorageDevice for Disk{
        fn sector_size(&self)->usize{512}
        fn sector_count(&self)->u64{(1u64<<24)*8}
        fn read_sectors(&self,s:u64,b:&mut [u8])->core::result::Result<usize,DeviceError>{
            if s%8!=0||b.len()%PAGE!=0{return Err(DeviceError::Unsupported);}
            let pages=self.pages.borrow();
            for (i,chunk) in b.chunks_mut(PAGE).enumerate(){
                if let Some(p)=pages.get(&(s/8+i as u64)){chunk.copy_from_slice(p);}else{chunk.fill(0);}
            }Ok(b.len())
        }
        fn write_sectors(&self,s:u64,b:&[u8])->core::result::Result<usize,DeviceError>{
            if s%8!=0||b.len()%PAGE!=0{return Err(DeviceError::Unsupported);}
            let mut pages=self.pages.borrow_mut();
            for (i,chunk) in b.chunks(PAGE).enumerate(){pages.insert(s/8+i as u64,chunk.try_into().unwrap());}
            Ok(b.len())
        }
        fn flush(&self)->core::result::Result<(),DeviceError>{if self.fail_flush.get(){Err(DeviceError::Unsupported)}else{Ok(())}}
        fn discard(&self,_:u64,_:u64)->core::result::Result<(),DeviceError>{Err(DeviceError::Unsupported)}
    }
    #[test]
    fn crc32c_reference(){assert_eq!(crc32c(b"123456789"),0xe3069283);}
    #[test]
    fn long_names_sparse_large_file_and_remount(){
        let d=Disk::new();let mut v=Volume::format(&d).unwrap();
        let mut path=alloc::vec![b'/'];path.extend_from_slice(&[b'x';255]);
        let offset=(5u64<<30)+4093;
        v.transaction(|t|{t.create(&path)?;t.write(&path,offset,b"abcdef")?;t.extend(&path,1u64<<40)?;Ok(())}).unwrap();
        assert_eq!(v.stat(&path).unwrap(),(1u64<<40,2,false));
        drop(v);let mut v=Volume::mount(&d).unwrap();
        let mut b=[9;10];assert_eq!(v.read(&path,offset-2,&mut b).unwrap(),10);
        assert_eq!(&b,b"\0\0abcdef\0\0");
        v.transaction(|t|t.rename(&path,b"/new")).unwrap();
        assert_eq!(v.stat(&path),Err(Error::NotFound));assert_eq!(v.stat(b"/new").unwrap().0,1u64<<40);
    }
    #[test]
    fn sequential_extent_coalescing_and_checkpoint_fallback(){
        let d=Disk::new();let mut v=Volume::format(&d).unwrap();
        v.transaction(|t|{t.create(b"/f")?;t.write(b"/f",0,&[1;PAGE*3])?;Ok(())}).unwrap();
        let id=v.current.lookup(b"/f").unwrap();assert_eq!(v.current.inodes[&id].extents.len(),1);
        v.transaction(|t|{t.write(b"/f",PAGE as u64,b"changed")?;Ok(())}).unwrap();
        let slot=v.slot;drop(v);
        d.pages.borrow_mut().get_mut(&(slot*SLOT_PAGES)).unwrap()[0]^=1;
        let v=Volume::mount(&d).unwrap();let mut b=[0;7];v.read(b"/f",PAGE as u64,&mut b).unwrap();assert_eq!(b,[1;7]);
    }
    #[test]
    fn failed_publication_requires_remount(){
        let d=Disk::new();let mut v=Volume::format(&d).unwrap();d.fail_flush.set(true);
        assert_eq!(v.transaction(|t|t.create(b"/lost")),Err(Error::Uncertain));
        assert_eq!(v.transaction(|t|t.create(b"/another")),Err(Error::Uncertain));
        d.fail_flush.set(false);let v=Volume::mount(&d).unwrap();
        assert_eq!(v.stat(b"/lost"),Err(Error::NotFound));
    }
    #[test]
    fn physical_address_above_four_gib_and_reclamation(){
        let d=Disk::new();let mut v=Volume::format(&d).unwrap();
        v.transaction(|t|{
            for n in 0..80{let p=alloc::format!("/f{n}");t.create(p.as_bytes())?;}
            t.write(b"/f79",0,&[7;PAGE*2])?;Ok(())
        }).unwrap();
        let id=v.current.lookup(b"/f79").unwrap();
        let physical=v.current.inodes[&id].page(0).unwrap();
        assert!(physical*PAGE as u64>4u64*1024*1024*1024);
        v.transaction(|t|t.truncate(b"/f79",3)).unwrap();
        v.transaction(|t|t.extend(b"/f79",8192)).unwrap();
        let mut b=[9;8192];assert_eq!(v.read(b"/f79",0,&mut b).unwrap(),8192);
        assert_eq!(&b[..3],&[7;3]);assert!(b[3..].iter().all(|&x|x==0));
        v.transaction(|t|t.remove(b"/f79")).unwrap();
        // Advance once more: the removed extent is now absent from both
        // checkpoint catalogs and must be available for future allocation.
        v.transaction(|t|t.mkdir(b"/empty").map(|_|())).unwrap();
        let free=FreeRuns::new(total_pages(&d).unwrap(),&v.current,v.previous.as_ref());
        assert!(free.0.range(..=physical).next_back().map_or(false,|(_,e)|*e>physical));
        drop(v);let v=Volume::mount(&d).unwrap();
        assert_eq!(v.stat(b"/f79"),Err(Error::NotFound));
    }
    #[test]
    fn read_only_vfs_mount_registry_and_inode_reads(){
        use crate::kernel::fs::{FileSystem,Path,OpenFlags,FsCredentials,DirEntry,VfsError,mount::MountTable};
        let d=Disk::new();let mut v=Volume::format(&d).unwrap();
        v.transaction(|t|{t.mkdir(b"/dir")?;t.create(b"/dir/file")?;t.write(b"/dir/file",5u64<<30,b"qfs")?;Ok(())}).unwrap();
        drop(v);
        let v=ReadOnlyVfs::mount(&d).unwrap();let mut mounts=MountTable::<2>::new();
        mounts.mount(Path::new("/").unwrap(),&v).unwrap();
        let fs=mounts.resolve(Path::new("/dir/file").unwrap()).unwrap().filesystem;
        let path=Path::new("/dir/file").unwrap();
        let f=fs.open(path,OpenFlags::RDONLY,FsCredentials::kernel()).unwrap();
        assert!(fs.super_block().read_only);
        assert_eq!(fs.lookup_inode(f.inode()).unwrap().size,(5u64<<30)+3);
        let mut b=[0;3];assert_eq!(fs.pread(&f,&mut b,5u64<<30).unwrap(),3);assert_eq!(&b,b"qfs");
        assert_eq!(fs.pwrite(&f,b"x",0),Err(VfsError::ReadOnly));
        let mut entries=[DirEntry::empty();2];assert_eq!(fs.readdir(Path::new("/dir").unwrap(),0,&mut entries).unwrap(),1);
        assert_eq!(entries[0].name(),"file");
    }

    #[test]
    fn writable_vfs_persistent_modes_and_stable_handles(){
        let d=Disk::new();drop(Volume::format(&d).unwrap());
        let v=WritableVfs::mount(&d).unwrap();
        let c=FsCredentials::kernel();let p=Path::new("/data").unwrap();
        let flags=OpenFlags::RDWR.union(OpenFlags::CREATE);
        let mut f=v.open_with_mode(p,flags,Permissions::new(0o640,0,0),c).unwrap();
        assert_eq!(v.pwrite(&f,b"abc",5u64<<30).unwrap(),3);
        let new=Path::new("/renamed").unwrap();v.rename(p,new,c).unwrap();
        let mut bytes=[0;3];assert_eq!(v.pread(&f,&mut bytes,5u64<<30).unwrap(),3);
        assert_eq!(&bytes,b"abc");
        assert_eq!(v.unlink(new,c),Err(VfsError::Busy));
        v.ftruncate(&f,2,c).unwrap();v.write(&mut f,b"xy").unwrap();
        v.close(f).unwrap();drop(v);
        let v=WritableVfs::mount(&d).unwrap();
        assert_eq!(v.lookup(new).unwrap().permissions.bits(),0o640);
        assert_eq!(v.lookup(new).unwrap().size,2);
        assert_eq!(v.open(new,OpenFlags::RDONLY,FsCredentials::user(12,12)),Err(VfsError::PermissionDenied));
        let f=v.open(new,OpenFlags::RDONLY,c).unwrap();
        let mut bytes=[0;2];v.pread(&f,&mut bytes,0).unwrap();assert_eq!(&bytes,b"xy");
        v.close(f).unwrap();v.unlink(new,c).unwrap();
        assert_eq!(v.lookup(new),Err(VfsError::NotFound));
    }
    #[test]
    fn writable_vfs_append_and_search_permissions(){
        let d=Disk::new();drop(Volume::format(&d).unwrap());
        let v=WritableVfs::mount(&d).unwrap();let c=FsCredentials::kernel();
        v.mkdir(Path::new("/private").unwrap(),Permissions::new(0o700,0,0),c).unwrap();
        let p=Path::new("/private/f").unwrap();
        let flags=OpenFlags::WRONLY.union(OpenFlags::CREATE).union(OpenFlags::APPEND);
        let mut a=v.open(p,flags,c).unwrap();
        let mut b=v.open(p,flags,c).unwrap();
        v.write(&mut a,b"A").unwrap();v.write(&mut b,b"B").unwrap();
        v.close(a).unwrap();v.close(b).unwrap();
        assert_eq!(v.open(p,OpenFlags::RDONLY,FsCredentials::user(42,42)),Err(VfsError::PermissionDenied));
        let f=v.open(p,OpenFlags::RDONLY,c).unwrap();
        let mut out=[0;2];v.pread(&f,&mut out,0).unwrap();assert_eq!(&out,b"AB");
        v.close(f).unwrap();
    }
    #[test]
    fn deep_paths_and_dynamic_catalog(){
        let d=Disk::new();let mut v=Volume::format(&d).unwrap();
        v.transaction(|t|{
            let mut p=Vec::new();
            for _ in 0..16{p.push(b'/');p.extend_from_slice(&[b'a';255]);t.mkdir(&p)?;}
            for n in 0..100000{let p=alloc::format!("/entry-{n:06}");t.create(p.as_bytes())?;}
            Ok(())
        }).unwrap();drop(v);
        let v=Volume::mount(&d).unwrap();assert_eq!(v.inode_count(),100017);
        assert!(v.stat(b"/entry-099999").is_ok());
    }
}
