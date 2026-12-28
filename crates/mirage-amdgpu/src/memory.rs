//! CPU-side GFX9 page-table construction and bounded VRAM extent management.
//! Addresses passed here must already be translated GPU/bus addresses, not
//! userspace pointers. Installing roots/TLB invalidation is ASIC-specific.
use alloc::vec::Vec;

pub const PAGE: u64 = 4096;
pub const ENTRIES: usize = 512;
pub const WINDOW: u64 = PAGE * ENTRIES as u64;
const ADDRESS_LIMIT: u64 = 1 << 48;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error { Invalid, Busy, NoSpace, NotFound }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Domain { System, Vram }

fn page_addr(addr: u64) -> bool { addr != 0 && addr < ADDRESS_LIMIT && addr % PAGE == 0 }
pub fn pte(addr: u64, domain: Domain, writable: bool) -> Result<u64, Error> {
    if !page_addr(addr) { return Err(Error::Invalid); }
    // GFX9: valid, system, snoop, read, write. No executable, PRT or huge pages.
    Ok(addr | 1 | if domain == Domain::System { 6 } else { 0 }
        | (1 << 5) | if writable { 1 << 6 } else { 0 })
}

/// Single 2 MiB GART window, contiguous table, scattered data pages.
pub struct Gart { entries: Vec<u64> }
impl Gart {
    pub fn new() -> Result<Self,Error> {
        let mut entries=Vec::new();
        entries.try_reserve_exact(ENTRIES).map_err(|_|Error::NoSpace)?;
        entries.resize(ENTRIES,0);
        Ok(Self{entries})
    }
    pub fn entries(&self) -> &[u64; ENTRIES] { self.entries.as_slice().try_into().unwrap() }
    pub fn map(&mut self, at: usize, pages: &[u64], domain: Domain, writable: bool) -> Result<(), Error> {
        let end = at.checked_add(pages.len()).filter(|&e|e<=ENTRIES).ok_or(Error::Invalid)?;
        if pages.is_empty() { return Err(Error::Invalid); }
        if self.entries[at..end].iter().any(|&v|v!=0) { return Err(Error::Busy); }
        for &addr in pages { pte(addr,domain,writable)?; }
        for (e,&addr) in self.entries[at..end].iter_mut().zip(pages) { *e=pte(addr,domain,writable)?; }
        Ok(())
    }
    pub fn unmap(&mut self, at: usize, count: usize) -> Result<(),Error> {
        let end=at.checked_add(count).filter(|&e|e<=ENTRIES).ok_or(Error::Invalid)?;
        if count==0 || self.entries[at..end].contains(&0) { return Err(Error::NotFound); }
        self.entries[at..end].fill(0);
        Ok(())
    }
}

/// A deliberately small four-level, 48-bit GPUVM tree with a single leaf.
/// The caller owns all four distinct page-table frames for its entire lifetime.
/// Intermediate PDEs are valid snooped system-memory directory pointers.
/// The root is never installed into hardware by this module.
pub struct VmWindow { base: u64, dirs: [Gart; 3], leaf: Gart }
impl VmWindow {
    pub fn new(base:u64, tables:[u64;4]) -> Result<Self,Error> {
        if base<WINDOW || base%WINDOW!=0 || base>=ADDRESS_LIMIT ||
            tables.iter().any(|&a|!page_addr(a)) ||
            tables.iter().enumerate().any(|(i,a)|tables[..i].contains(a)) {
            return Err(Error::Invalid);
        }
        let mut dirs=[Gart::new()?,Gart::new()?,Gart::new()?];
        for (i,shift) in [39,30,21].into_iter().enumerate() {
            dirs[i].entries[((base>>shift)&511) as usize]=tables[i+1]|7;
        }
        Ok(Self{base,dirs,leaf:Gart::new()?})
    }
    fn index(&self,va:u64)->Result<usize,Error>{
        if va%PAGE!=0||va<self.base||va-self.base>=WINDOW{return Err(Error::Invalid);}
        Ok(((va-self.base)/PAGE) as usize)
    }
    pub fn map(&mut self,va:u64,pages:&[u64],domain:Domain,writable:bool)->Result<(),Error>{
        let idx=self.index(va)?; self.leaf.map(idx,pages,domain,writable)
    }
    pub fn unmap(&mut self,va:u64,count:usize)->Result<(),Error>{
        let idx=self.index(va)?; self.leaf.unmap(idx,count)
    }
    pub fn table(&self,level:usize)->Option<&[u64;ENTRIES]> {
        if level==3 {Some(self.leaf.entries())}else{self.dirs.get(level).map(Gart::entries)}
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Extent { pub base:u64, pub bytes:u64 }
impl Extent {
    fn end(self)->Result<u64,Error>{
        if self.bytes==0 || self.base%PAGE!=0 || self.bytes%PAGE!=0 { return Err(Error::Invalid); }
        self.base.checked_add(self.bytes).filter(|&x|x<=ADDRESS_LIMIT).ok_or(Error::Invalid)
    }
}
/// First-fit allocator over verified GPU physical VRAM, independent of BAR
/// visibility. Reserve firmware/display areas before any allocations. The
/// constructor is intentionally not used with PCI BAR sizes or guessed VRAM.
pub struct Vram { arena:Extent, blocked:Vec<Extent>, live:Vec<Extent> }
impl Vram {
    pub fn new(arena:Extent,reserved:&[Extent])->Result<Self,Error>{
        let end=arena.end()?;
        if reserved.len()>256 {return Err(Error::Invalid);}
        let mut blocked=Vec::new();
        blocked.try_reserve_exact(reserved.len()).map_err(|_|Error::NoSpace)?;
        for &r in reserved {
            if r.base<arena.base||r.end()?>end{return Err(Error::Invalid);}
            blocked.push(r);
        }
        Ok(Self{arena,blocked,live:Vec::new()})
    }
    pub fn allocate(&mut self,bytes:u64,alignment:u64)->Result<Extent,Error>{
        if bytes==0||bytes%PAGE!=0||alignment<PAGE||!alignment.is_power_of_two(){return Err(Error::Invalid);}
        if self.live.len()>=1024{return Err(Error::NoSpace);}
        let mut at=self.arena.base;
        loop {
            at=at.checked_add(alignment-1).ok_or(Error::NoSpace)?&!(alignment-1);
            let end=at.checked_add(bytes).filter(|&v|v<=self.arena.end().unwrap()).ok_or(Error::NoSpace)?;
            let collision=self.blocked.iter().chain(&self.live).filter(|r|at<r.base+r.bytes&&r.base<end)
                .map(|r|r.base+r.bytes).max();
            if let Some(next)=collision {at=next;continue;}
            self.live.try_reserve(1).map_err(|_|Error::NoSpace)?;
            let r=Extent{base:at,bytes};self.live.push(r);return Ok(r);
        }
    }
    pub fn free(&mut self,r:Extent)->Result<(),Error>{
        let i=self.live.iter().position(|x|*x==r).ok_or(Error::NotFound)?;
        self.live.swap_remove(i);Ok(())
    }
    pub fn used(&self)->u64 {self.live.iter().map(|r|r.bytes).sum()}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mappings_are_atomic_and_permissions_are_explicit(){
        let mut g=Gart::new().unwrap();
        assert_eq!(g.map(1,&[0x1000,3],Domain::System,true),Err(Error::Invalid));
        assert_eq!(g.entries()[1],0);
        g.map(1,&[0x9000,0x2000],Domain::System,false).unwrap();
        assert_eq!(g.entries()[1],0x9027);
        assert_eq!(g.map(2,&[0x4000],Domain::Vram,true),Err(Error::Busy));
        assert_eq!(g.unmap(1,3),Err(Error::NotFound));
        g.unmap(1,2).unwrap();assert_eq!(g.entries()[2],0);
    }
    #[test]
    fn builds_four_levels_and_rejects_bad_va(){
        let va=0x1234_6000_0000;
        let mut vm=VmWindow::new(va,[0x1000,0x2000,0x3000,0x4000]).unwrap();
        assert_eq!(vm.table(0).unwrap()[((va>>39)&511)as usize],0x2007);
        assert_eq!(vm.table(2).unwrap()[((va>>21)&511)as usize],0x4007);
        vm.map(va+PAGE,&[0x5000],Domain::Vram,true).unwrap();
        assert_eq!(vm.table(3).unwrap()[1],0x5061);
        assert_eq!(vm.map(va+WINDOW,&[0x1000],Domain::System,true),Err(Error::Invalid));
        vm.unmap(va+PAGE,1).unwrap();
    }
    #[test]
    fn vram_skips_reservations_and_reuses_freed_space(){
        let mut v=Vram::new(Extent{base:0,bytes:16*PAGE},&[
            Extent{base:0,bytes:3*PAGE},Extent{base:8*PAGE,bytes:4*PAGE}]).unwrap();
        let a=v.allocate(4*PAGE,4*PAGE).unwrap();assert_eq!(a.base,4*PAGE);
        let b=v.allocate(4*PAGE,4*PAGE).unwrap();assert_eq!(b.base,12*PAGE);
        assert_eq!(v.allocate(2*PAGE,PAGE),Err(Error::NoSpace));
        v.free(a).unwrap(); assert_eq!(v.free(a),Err(Error::NotFound));
        assert_eq!(v.allocate(4*PAGE,4*PAGE).unwrap(),a);assert_eq!(v.used(),8*PAGE);
    }
}
