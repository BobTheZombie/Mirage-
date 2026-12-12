//! Bounded clean, write-through QFS data-page cache. The volume operation
//! lock orders cache updates with extent allocation and disk transactions.
//! Physical sector tags avoid aliasing hard links. Never cache journal sectors.
const SECTOR:usize=512;
const SECTORS:usize=8;
const PAGES:usize=16;
struct Page { tag:u64, valid:u8, bytes:[u8;SECTOR*SECTORS] }
impl Page {const fn new()->Self{Self{tag:0,valid:0,bytes:[0;SECTOR*SECTORS]}}}
pub(super) struct PageCache { pages:[Page;PAGES] }
impl PageCache {
    pub const fn new()->Self{Self{pages:[const{Page::new()};PAGES]}}
    pub fn clear(&mut self){for p in &mut self.pages{p.valid=0;}}
    fn location(sector:u64)->(usize,u64,usize){
        let tag=sector/SECTORS as u64;
        ((tag%PAGES as u64) as usize,tag,(sector%SECTORS as u64) as usize)
    }
    pub fn invalidate(&mut self,first:u64,bytes:usize){
        for n in 0..bytes/SECTOR{
            let (i,tag,s)=Self::location(first+n as u64);
            if self.pages[i].tag==tag{self.pages[i].valid &= !(1<<s);}
        }
    }
    pub fn copy(&self,first:u64,out:&mut [u8])->bool{
        if out.len()%SECTOR!=0{return false;}
        // All-or-nothing lookup; a miss leaves the caller's buffer unchanged.
        for n in 0..out.len()/SECTOR{
            let (i,tag,s)=Self::location(first+n as u64);
            let p=&self.pages[i];
            if p.tag!=tag || p.valid&(1<<s)==0{return false;}
        }
        for (n,chunk) in out.chunks_mut(SECTOR).enumerate(){
            let (i,_,s)=Self::location(first+n as u64);
            chunk.copy_from_slice(&self.pages[i].bytes[s*SECTOR..(s+1)*SECTOR]);
        }
        true
    }
    pub fn insert(&mut self,first:u64,data:&[u8]){
        if data.len()%SECTOR!=0{return;}
        for (n,chunk) in data.chunks(SECTOR).enumerate(){
            let (i,tag,s)=Self::location(first+n as u64);
            let p=&mut self.pages[i];
            if p.tag!=tag{p.valid=0;p.tag=tag;}
            p.bytes[s*SECTOR..(s+1)*SECTOR].copy_from_slice(chunk);
            p.valid|=1<<s;
        }
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn qfs_cache_partial_validity_collision_and_invalidation(){
        let mut c=PageCache::new();
        let data=[0x5a;1024];let mut out=[0;1024];
        c.insert(7,&data);
        assert!(c.copy(7,&mut out));assert_eq!(out,data);
        c.invalidate(8,512);out.fill(7);
        assert!(!c.copy(7,&mut out));assert_eq!(out,[7;1024]);
        c.insert(8,&data[..512]);assert!(c.copy(7,&mut out));
        c.insert(7+128,&[0x33;512]);
        assert!(!c.copy(7,&mut out[..512]));
        c.clear();assert!(!c.copy(8,&mut out[..512]));
    }
}
