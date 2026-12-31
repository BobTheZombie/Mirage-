//! Renoir (PCI 1002:1636) hardware bring-up protocol. Register numbers are
//! dword offsets, not byte offsets. See docs/AMDGPU-STAGE3.md for sources.
//! No raw register access or DMA ownership is granted by these helpers.
use crate::memory::Extent;

pub const DEVICE_ID: u32 = 0x1636_1002;
pub const MP0: u32 = 0x16000;
pub const MMHUB: u32 = 0x1a000;
pub const GC: u32 = 0x2000;
pub const SDMA0: u32 = 0x1260;
pub const IH: u32 = 0x10a0;
pub const PSP_BOOT: u32 = MP0 + 0x63;
pub const PSP_STATUS: u32 = MP0 + 0x80;
pub const PSP_RING_LO: u32 = MP0 + 0x85;
pub const PSP_RING_HI: u32 = MP0 + 0x86;
pub const PSP_RING_SIZE: u32 = MP0 + 0x87;
pub const PSP_SOL: u32 = MP0 + 0x91;
// NBIF0 segment 2 + NBIO 7.0 RCC_CONFIG_MEMSIZE (MiB).
pub const NBIO_MEMSIZE: u32 = 0x0d20 + 0x00c3;
pub const PSP_READY: u32 = 1 << 31;
pub const PSP_CAN_INIT_RINGS: u32 = 0x0004_0000;

pub const REGISTERS: &[(&str, u32)] = &[
    ("psp_boot", PSP_BOOT), ("psp_status", PSP_STATUS),
    ("psp_ring_lo", PSP_RING_LO), ("psp_ring_hi", PSP_RING_HI),
    ("psp_ring_size", PSP_RING_SIZE), ("psp_sol", PSP_SOL),
    ("mmhub_fb_base", MMHUB + 0x082c), ("mmhub_fb_top", MMHUB + 0x082d),
    ("mmhub_fb_offset", MMHUB + 0x0817), ("mmhub_vm0", MMHUB + 0x06c0),
    ("gfxhub_fb_base", GC + 0x0980), ("gfxhub_fb_top", GC + 0x0981),
    ("gfxhub_fb_offset", GC + 0x096b), ("gfxhub_vm0", GC + 0x0880),
    ("sdma0_status", SDMA0 + 0x25), ("sdma0_f32_cntl", SDMA0 + 0x2a),
    ("sdma0_ucode_checksum", SDMA0 + 0x29), ("sdma0_rb_cntl", SDMA0 + 0x80),
    ("sdma0_rptr", SDMA0 + 0x83), ("sdma0_rptr_hi", SDMA0 + 0x84),
    ("sdma0_wptr", SDMA0 + 0x85), ("sdma0_wptr_hi", SDMA0 + 0x86),
    ("ih_rb_cntl", IH + 0x80), ("ih_rptr", IH + 0x83), ("ih_wptr", IH + 0x84),
    ("nbio_memsize_mib", NBIO_MEMSIZE),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Identity, Decode, BarType, BarMask, Restore, Range, Inconsistent,
    Busy, Unavailable, Timeout, Rejected(u16),
}
pub trait Config {
    fn read(&mut self, offset: u8) -> u32;
    fn write(&mut self, offset: u8, value: u32);
    fn command(&mut self, value: u16);
}

/// Only before other CPUs/drivers start, under exclusive PCI config access.
/// Exactly restores BAR and command even if a size mask is invalid. Never
/// writes the PCI status halfword (which contains W1C bits).
pub fn size_bar5(c: &mut impl Config) -> Result<Extent, Error> {
    if c.read(0) != DEVICE_ID || (c.read(0x0c) >> 16) & 0x7f != 0
        || c.read(8) >> 24 != 3 { return Err(Error::Identity); }
    // BAR5 must be a standalone register, not the upper half of BAR4.
    let mut index=0;
    while index<5 {
        let bar=c.read(0x10+index*4);
        if bar&1==0 && bar&6==4 { index+=2; } else { index+=1; }
    }
    if index!=5 { return Err(Error::BarType); }
    let original = c.read(0x24);
    let command = c.read(4) as u16;
    if original & 15 != 0 || original == 0 { return Err(Error::BarType); }
    if command & 2 == 0 { return Err(Error::Decode); }
    // BAR sizing must not proceed with decoding enabled.
    c.command(command & !3);
    if c.read(4) as u16 != command & !3 {
        c.command(command);
        return Err(if c.read(4) as u16 == command { Error::Decode } else { Error::Restore });
    }
    c.write(0x24, u32::MAX);
    let mask = c.read(0x24);
    c.write(0x24, original);
    let bar_restored = c.read(0x24) == original;
    // If BAR restore failed, leave decoding stopped rather than enable an
    // unknown aperture. Report this exceptional failure, do not map/read it.
    if !bar_restored { return Err(Error::Restore); }
    c.command(command);
    if c.read(4) as u16 != command { return Err(Error::Restore); }
    if mask & 15 != 0 { return Err(Error::BarMask); }
    let bytes = u64::from((!mask).wrapping_add(1));
    let base = u64::from(original);
    if !bytes.is_power_of_two() || bytes > 2*1024*1024
        || REGISTERS.iter().any(|&(_, r)| u64::from(r)*4+4 > bytes)
        || base < 0x10_0000 || base % bytes != 0
        || base + bytes > 1u64 << 32 { return Err(Error::BarMask); }
    Ok(Extent { base, bytes })
}

/// Size the standalone 64-bit prefetchable framebuffer BAR, using the
/// same exclusive boot-time configuration transaction as BAR5. The
/// aperture is used only to translate the GOP scanout address.
pub fn size_bar0(c:&mut impl Config)->Result<Extent,Error>{
    if c.read(0)!=DEVICE_ID || (c.read(0x0c)>>16)&0x7f!=0 || c.read(8)>>24!=3{
        return Err(Error::Identity);
    }
    let lo=c.read(0x10);let hi=c.read(0x14);
    if lo&15!=12{return Err(Error::BarType);}
    let command=c.read(4)as u16;
    if command&2==0{return Err(Error::Decode);}
    c.command(command&!3);
    if c.read(4)as u16!=command&!3{
        c.command(command);
        return Err(if c.read(4)as u16==command{Error::Decode}else{Error::Restore});
    }
    c.write(0x10,u32::MAX);c.write(0x14,u32::MAX);
    let mask_lo=c.read(0x10);let mask_hi=c.read(0x14);
    c.write(0x14,hi);c.write(0x10,lo);
    if c.read(0x10)!=lo||c.read(0x14)!=hi{return Err(Error::Restore);}
    c.command(command);
    if c.read(4)as u16!=command{return Err(Error::Restore);}
    if mask_lo&15!=12{return Err(Error::BarMask);}
    let mask=(u64::from(mask_hi)<<32)|u64::from(mask_lo&!15);
    let bytes=(!mask).wrapping_add(1);
    let base=(u64::from(hi)<<32)|u64::from(lo&!15);
    if !bytes.is_power_of_two()||bytes<4096||bytes>64u64<<30||base<0x100000
        ||base%bytes!=0||base.checked_add(bytes).is_none_or(|e|e>1u64<<52){
        return Err(Error::BarMask);
    }
    Ok(Extent{base,bytes})
}

/// Decode both hubs independently. The GPU MC address is not a CPU
/// physical address; the APU framebuffer-offset register is the candidate.
/// The caller must independently verify reservation of the physical range.
pub fn uma_candidate(mm: [u32; 3], gfx: [u32; 3]) -> Result<(Extent, Extent), Error> {
    let decode = |v: [u32; 3]| -> Result<(Extent, Extent), Error> {
        if v.iter().any(|&x| x == u32::MAX) { return Err(Error::Unavailable); }
        let [base, top, offset] = v.map(|x| u64::from(x & 0x00ff_ffff) << 24);
        let bytes = top.checked_add(1<<24).and_then(|e| e.checked_sub(base)).ok_or(Error::Range)?;
        if bytes > 64u64<<30 || offset == 0 || offset.checked_add(bytes).is_none() {
            return Err(Error::Range);
        }
        Ok((Extent { base, bytes }, Extent { base: offset, bytes }))
    };
    let m = decode(mm)?;
    if m != decode(gfx)? { return Err(Error::Inconsistent); }
    Ok(m)
}

/// Interpret each block independently. C2PMSG_35 is a bootloader mailbox,
/// not a prerequisite for communicating with an already running secure OS.
pub fn psp_admission(sol:u32,status:u32,ring:[u32;3])->Result<(),Error>{
    if sol==0 || sol==u32::MAX || status==u32::MAX || ring.contains(&u32::MAX) {
        return Err(Error::Unavailable);
    }
    if status&PSP_READY==0 || status&0xffff!=0 || ring!=[0;3]{
        return Err(Error::Busy);
    }
    Ok(())
}
pub struct Snapshot<'a> { pub values: &'a [u32; REGISTERS.len()] }
impl Snapshot<'_>{
    pub fn reg(&self,r:u32)->u32{
        REGISTERS.iter().position(|&(_,reg)|reg==r).map_or(u32::MAX,|i|self.values[i])
    }
    pub fn psp(&self)->Result<(),Error>{
        psp_admission(self.reg(PSP_SOL),self.reg(PSP_STATUS),
            [self.reg(PSP_RING_LO),self.reg(PSP_RING_HI),self.reg(PSP_RING_SIZE)])
    }
    pub fn uma(&self)->Result<(Extent,Extent),Error>{
        uma_candidate(
            [self.reg(MMHUB+0x082c),self.reg(MMHUB+0x082d),self.reg(MMHUB+0x0817)],
            [self.reg(GC+0x0980),self.reg(GC+0x0981),self.reg(GC+0x096b)])
    }
    pub fn memsize_bytes(&self)->Result<u64,Error>{
        let mib=self.reg(NBIO_MEMSIZE);
        if mib==0 || mib==u32::MAX || mib>65536{return Err(Error::Unavailable);}
        Ok(u64::from(mib)<<20)
    }
    /// Report enable/halt bits only; an inaccessible register produces None.
    pub fn bit0(&self,reg:u32)->Option<bool>{
        let v=self.reg(reg);
        (v!=u32::MAX).then_some(v&1!=0)
    }
    pub fn sdma_observed(&self)->bool{
        let status=self.reg(SDMA0+0x25);
        status!=0 && status!=u32::MAX && self.reg(SDMA0+0x2a)!=u32::MAX
    }
    /// Independent evidence of at least one functioning register block.
    /// This is read-only discovery, not hardware readiness or ownership.
    pub fn observed(&self)->bool{
        let sol=self.reg(PSP_SOL);
        let status=self.reg(PSP_STATUS);
        (sol!=0 && sol!=u32::MAX && status!=u32::MAX && status!=0)
            || self.uma().is_ok() || self.sdma_observed()
    }
}

pub trait Mailbox {
    fn read(&mut self, register: u32) -> u32;
    fn send_query(&mut self);
}
/// One non-DMA query. Refuse an active/unknown firmware ring, failed PSP
/// status, dead SOS, or inaccessible registers. The caller must serialize
/// calls and quarantine the mailbox after timeout; never reissue blindly.
pub fn can_init_rings(m: &mut impl Mailbox, polls: usize) -> Result<u32, Error> {
    if polls == 0 { return Err(Error::Timeout); }
    let sol = m.read(PSP_SOL);
    let status = m.read(PSP_STATUS);
    let ring = [m.read(PSP_RING_LO), m.read(PSP_RING_HI), m.read(PSP_RING_SIZE)];
    psp_admission(sol,status,ring)?;
    // A preexisting response for this exact query is ambiguous unless
    // the command is observed in progress after our own write.
    let stale = status & 0x7fff_0000 == PSP_CAN_INIT_RINGS;
    let mut saw_busy=false;
    m.send_query();
    for _ in 0..polls {
        let s = m.read(PSP_STATUS);
        if s == u32::MAX { return Err(Error::Unavailable); }
        if s & PSP_READY != 0 {
            // Do not accept an unchanged stale response. The command field
            // must still identify the submitted query.
            // A posted mailbox write can initially read back the exact
            // pre-write status. Never accept it as completion; allow the
            // bounded poll budget for the device to observe the command.
            if !saw_busy && s==status {
                core::hint::spin_loop();
                continue;
            }
            if s & 0x7fff_0000 != PSP_CAN_INIT_RINGS || (stale && !saw_busy) { return Err(Error::Inconsistent); }
            return if s & 0xffff == 0 { Ok(s) } else { Err(Error::Rejected(s as u16)) };
        }
        saw_busy=true;
        core::hint::spin_loop();
    }
    Err(Error::Timeout)
}

/// IH v4 vectors are 32 bytes. Only a matching SDMA0 trap can retire the
/// dedicated ring's fence; other clients and VMIDs are not our interrupt.
pub fn sdma0_trap(words: [u32; 8], ring: u8, vmid: u8) -> bool {
    let h = u32::from_le(words[0]);
    vmid < 16 && h as u8 == 0x08 && (h >> 8) as u8 == 0xe0
        && (h >> 16) as u8 == ring && ((h >> 24) & 15) as u8 == vmid
}

/// Bound an IH drain to a validated ring geometry; overflow is loss of
/// interrupt history, not a reason to synthesize completion.
pub fn ih_pending(bytes: u32, rptr: u32, wptr: u32, overflow: bool) -> Result<u32, Error> {
    if overflow || bytes < 64 || !bytes.is_power_of_two() || bytes > 1024*1024
        || rptr >= bytes || wptr >= bytes || (rptr | wptr) & 31 != 0 {
        return Err(Error::Range);
    }
    Ok((wptr.wrapping_sub(rptr) & (bytes-1)) / 32)
}

/// Test payload deliberately differs from its destination's initial fill.
/// Called after the actual IRQ fence; does not copy any data.
pub fn verify_copy(sequence: u32, retired: u32, source: &[u8], destination: &[u8]) -> bool {
    sequence != 0 && sequence == retired && !source.is_empty()
        && source.len() == destination.len()
        && source.iter().enumerate().all(|(i, &b)| b == pattern(i))
        && source == destination
}
pub fn pattern(i: usize) -> u8 { ((i.wrapping_mul(73) ^ (i >> 8)) as u8) ^ 0xa5 }

#[cfg(test)]
mod tests {
    use super::*;
    struct Pci { bar: u32, command: u16, mask: u32 }
    impl Config for Pci {
        fn read(&mut self, o: u8) -> u32 { match o {
            0=>DEVICE_ID, 4=>self.command as u32, 8=>0x03000000,
            0x24=>if self.bar == u32::MAX {self.mask}else{self.bar}, _=>0
        }}
        fn write(&mut self, o:u8,v:u32){assert_eq!(o,0x24);assert_eq!(self.command&3,0);self.bar=v;}
        fn command(&mut self,v:u16){self.command=v;}
    }
    #[test]
    fn bar_probe_restores_even_on_bad_mask() {
        let mut p=Pci{bar:0xd0400000,command:7,mask:0xfff80000};
        assert_eq!(size_bar5(&mut p),Ok(Extent{base:0xd0400000,bytes:0x80000}));
        p.mask=0xffff0000;
        assert_eq!(size_bar5(&mut p),Err(Error::BarMask));
        assert_eq!((p.bar,p.command),(0xd0400000,7));
        p.mask=0xfff85000;
        assert_eq!(size_bar5(&mut p),Err(Error::BarMask));
    }
    #[test]
    fn bar0_preserves_both_halves_and_decode() {
        struct Pci64 { lo:u32, hi:u32, command:u16, mask_lo:u32, mask_hi:u32 }
        impl Config for Pci64 {
            fn read(&mut self,o:u8)->u32 { match o {
                0=>DEVICE_ID, 4=>self.command as u32, 8=>0x03000000,
                0x10=>if self.lo==u32::MAX{self.mask_lo}else{self.lo},
                0x14=>if self.hi==u32::MAX{self.mask_hi}else{self.hi}, _=>0,
            }}
            fn write(&mut self,o:u8,v:u32){
                assert_eq!(self.command&3,0);
                match o{0x10=>self.lo=v,0x14=>self.hi=v,_=>panic!("unexpected BAR")}
            }
            fn command(&mut self,v:u16){self.command=v;}
        }
        let mut p=Pci64{lo:0xe000000c,hi:0xfa,command:7,mask_lo:0xe000000c,mask_hi:u32::MAX};
        assert_eq!(size_bar0(&mut p),Ok(Extent{base:0xfae0000000,bytes:512<<20}));
        assert_eq!((p.lo,p.hi,p.command),(0xe000000c,0xfa,7));
        p.mask_lo=0xe001000c;
        assert_eq!(size_bar0(&mut p),Err(Error::BarMask));
        assert_eq!((p.lo,p.hi,p.command),(0xe000000c,0xfa,7));
    }
    #[test]
    fn uma_requires_agreement() {
        let hub=[0x400,0x41f,0x80];
        assert_eq!(uma_candidate(hub,hub),Ok((Extent{base:0x4_0000_0000,bytes:0x20000000},Extent{base:0x80000000,bytes:0x20000000})));
        assert_eq!(uma_candidate(hub,[0x400,0x41e,0x80]),Err(Error::Inconsistent));
    }
    struct Psp { sent:bool, busy:bool, initial:u32, response:u32 }
    impl Mailbox for Psp {
        fn read(&mut self,r:u32)->u32{match r{
            PSP_BOOT=>u32::MAX, PSP_SOL=>1, PSP_STATUS=>if self.sent{self.response}else{self.initial},
            PSP_RING_LO=>self.busy as u32,_=>0
        }}
        fn send_query(&mut self){assert!(!self.sent);self.sent=true;}
    }
    #[test]
    fn mailbox_rejects_busy_stale_and_timeout() {
        let mut p=Psp{sent:false,busy:true,initial:PSP_READY,response:PSP_READY|PSP_CAN_INIT_RINGS};
        assert_eq!(can_init_rings(&mut p,3),Err(Error::Busy));assert!(!p.sent);
        p.busy=false;assert_eq!(can_init_rings(&mut p,3),Ok(PSP_READY|PSP_CAN_INIT_RINGS));
        p.sent=false;p.response=PSP_READY;assert_eq!(can_init_rings(&mut p,3),Err(Error::Timeout));
        p.sent=false;p.response=0;assert_eq!(can_init_rings(&mut p,3),Err(Error::Timeout));
        p.sent=false;p.initial=PSP_READY|PSP_CAN_INIT_RINGS;p.response=p.initial;
        assert_eq!(can_init_rings(&mut p,3),Err(Error::Timeout));
    }
    #[test]
    fn mailbox_tolerates_delayed_posted_write_but_not_stale_completion(){
        struct Delayed { initial:u32, seq:[u32;4], n:usize, sent:bool }
        impl Mailbox for Delayed{
            fn read(&mut self,r:u32)->u32{match r{
                PSP_SOL=>1,PSP_STATUS=>if !self.sent{self.initial}else{
                    let v=self.seq[self.n.min(3)]; self.n+=1;v
                },_=>0
            }}
            fn send_query(&mut self){assert!(!self.sent);self.sent=true;}
        }
        let ack=PSP_READY|PSP_CAN_INIT_RINGS;
        let mut p=Delayed{initial:PSP_READY,seq:[PSP_READY,0,ack,ack],n:0,sent:false};
        assert_eq!(can_init_rings(&mut p,4),Ok(ack));
        let mut p=Delayed{initial:ack,seq:[ack,ack,0,ack],n:0,sent:false};
        assert_eq!(can_init_rings(&mut p,4),Ok(ack));
        let mut p=Delayed{initial:ack,seq:[ack;4],n:0,sent:false};
        assert_eq!(can_init_rings(&mut p,4),Err(Error::Timeout));
        let mut p=Delayed{initial:PSP_READY,seq:[PSP_READY|0x20000;4],n:0,sent:false};
        assert_eq!(can_init_rings(&mut p,4),Err(Error::Inconsistent));
    }
    #[test]
    fn dell_live_snapshot_boot_mailbox_unavailable(){
        // Observed Dell registers, plus a synthetic NBIO size for decoder coverage.
        let mut values=[0;REGISTERS.len()];
        let mut set=|reg,value|values[REGISTERS.iter().position(|&(_,r)|r==reg).unwrap()]=value;
        set(PSP_BOOT,u32::MAX);set(PSP_SOL,0xe2f85);set(PSP_STATUS,PSP_READY);
        for (reg,value) in [
            (MMHUB+0x082c,0xf400),(MMHUB+0x082d,0xf41f),(MMHUB+0x0817,0x410),
            (GC+0x0980,0xf400),(GC+0x0981,0xf41f),(GC+0x096b,0x410),
            (SDMA0+0x25,0x46dee557),(SDMA0+0x2a,1),
            (NBIO_MEMSIZE,512)]{set(reg,value);}
        let snapshot=Snapshot{values:&values};
        assert!(snapshot.observed());assert!(snapshot.psp().is_ok());assert!(snapshot.sdma_observed());
        assert_eq!(snapshot.uma(),Ok((Extent{base:0xf4_0000_0000,bytes:0x20000000},
            Extent{base:0x4_1000_0000,bytes:0x20000000})));
        assert_eq!(snapshot.memsize_bytes(),Ok(512<<20));
        assert!(!Snapshot{values:&[u32::MAX;REGISTERS.len()]}.observed());
        assert!(!Snapshot{values:&[0;REGISTERS.len()]}.observed());
        assert_eq!(psp_admission(1,PSP_READY,[0,0,u32::MAX]),Err(Error::Unavailable));
        assert_eq!(psp_admission(1,PSP_READY,[0,0,4096]),Err(Error::Busy));
    }
    #[test]
    fn interrupt_and_data_validation() {
        let mut iv=[0;8];iv[0]=0x0000_e008u32.to_le();
        assert!(sdma0_trap(iv,0,0));assert!(!sdma0_trap(iv,1,0));assert!(!sdma0_trap(iv,0,1));
        assert_eq!(ih_pending(128,96,32,false),Ok(2));
        assert!(ih_pending(128,96,32,true).is_err());
        let source:[u8;512]=core::array::from_fn(pattern);
        assert!(!verify_copy(1,0,&source,&source));
        assert!(!verify_copy(1,1,&source,&[0;512]));
        assert!(verify_copy(1,1,&source,&source));
    }
}
