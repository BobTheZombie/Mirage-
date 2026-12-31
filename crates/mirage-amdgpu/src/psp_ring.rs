//! PSP 12.0 empty GPCOM ring lifecycle. Only fixed commands and a
//! pre-admitted local VRAM address; no firmware upload or payload submission.
use crate::renoir::{self,Error,PSP_STATUS,PSP_READY,PSP_SOL,PSP_RING_LO,PSP_RING_HI,PSP_RING_SIZE};
pub const INIT_GPCOM:u32=0x0002_0000;
pub const DESTROY:u32=0x0003_0000;
pub const RING_BYTES:u32=4096;
pub const GPCOM_WPTR:u32=renoir::MP0+0x83; // C2PMSG_67
pub const GPCOM_RPTR:u32=renoir::MP0+0x84; // C2PMSG_68
pub trait Port {
    fn read(&mut self,reg:u32)->u32;
    fn set_ring(&mut self,mc:u64);
    fn issue_init(&mut self);
    fn issue_destroy(&mut self);
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Stage { Admission, Address, Init, Destroy, Retired }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Report {pub stage:Stage,pub init:Option<u32>,pub destroy:Option<u32>,pub error:Option<Error>}
fn wait(p:&mut impl Port,cmd:u32,prior:u32,polls:usize)->Result<u32,(Error,u32)>{
    let mut last=0;
    let mut saw_busy=false;
    for _ in 0..polls{
        last=p.read(PSP_STATUS);
        if last==u32::MAX{return Err((Error::Unavailable,last));}
        if last&PSP_READY!=0{
            // The previous command's exact ready status can still be
            // visible while a posted MMIO write reaches the device.
            // It never proves progress; a different ready response fails.
            if !saw_busy&&last==prior{core::hint::spin_loop();continue;}
            if last&0x7fff_0000!=cmd{return Err((Error::Inconsistent,last));}
            if last&0xffff!=0{return Err((Error::Rejected(last as u16),last));}
            return Ok(last);
        }
        saw_busy=true;
        core::hint::spin_loop();
    }
    Err((Error::Timeout,last))
}
/// Caller must hold the exclusive mailbox lock, already own and zero this
/// dedicated 4 KiB page in proven local VRAM, and keep it quarantined for the
/// entire boot even on rejection/timeout. No CPU address is passed to PSP.
/// A completed create+destroy proves control-plane acceptance, not DMA.
pub fn exercise(p:&mut impl Port,mc:u64,polls:usize)->Report{
    let mut r=Report{stage:Stage::Admission,init:None,destroy:None,error:None};
    let status=p.read(PSP_STATUS);
    let sol=p.read(PSP_SOL);
    let ring=[p.read(PSP_RING_LO),p.read(PSP_RING_HI),p.read(PSP_RING_SIZE)];
    if let Err(e)=renoir::psp_admission(sol,status,ring){r.error=Some(e);return r;}
    if status!=(PSP_READY|renoir::PSP_CAN_INIT_RINGS)||p.read(GPCOM_WPTR)!=0||p.read(GPCOM_RPTR)!=0
        ||mc==0||mc&4095!=0||mc>=1<<48||polls==0{
        r.error=Some(Error::Busy);return r;
    }
    r.stage=Stage::Address;
    p.set_ring(mc);
    // A rejected address is not a reason to submit a command anyway.
    if [p.read(PSP_RING_LO),p.read(PSP_RING_HI),p.read(PSP_RING_SIZE)]
        !=[mc as u32,(mc>>32)as u32,RING_BYTES]{
        r.error=Some(Error::Inconsistent);return r;
    }
    r.stage=Stage::Init;
    p.issue_init();
    match wait(p,INIT_GPCOM,status,polls){
        Ok(v)=>r.init=Some(v),
        Err((e,v))=>{r.init=Some(v);r.error=Some(e);return r;}
    }
    // Do not advance WPTR or submit a frame. Destroy only a positively
    // acknowledged ring; timeout leaves all memory permanently quarantined.
    r.stage=Stage::Destroy;
    p.issue_destroy();
    match wait(p,DESTROY,PSP_READY|INIT_GPCOM,polls){
        Ok(v)=>r.destroy=Some(v),
        Err((e,v))=>{r.destroy=Some(v);r.error=Some(e);return r;}
    }
    r.stage=Stage::Retired;
    r
}

#[cfg(test)]
mod tests{
    use super::*;
    struct Fake{status:u32,ring:[u32;3],init:u32,destroy:u32,events:[u8;3],n:usize}
    impl Port for Fake{
        fn read(&mut self,r:u32)->u32{match r{
            PSP_STATUS=>self.status,PSP_SOL=>1,PSP_RING_LO=>self.ring[0],
            PSP_RING_HI=>self.ring[1],PSP_RING_SIZE=>self.ring[2],_=>0}}
        fn set_ring(&mut self,mc:u64){self.ring=[mc as u32,(mc>>32)as u32,RING_BYTES];self.events[self.n]=1;self.n+=1;}
        fn issue_init(&mut self){self.status=self.init;self.events[self.n]=2;self.n+=1;}
        fn issue_destroy(&mut self){self.status=self.destroy;self.events[self.n]=3;self.n+=1;}
    }
    fn fake()->Fake{Fake{status:PSP_READY|renoir::PSP_CAN_INIT_RINGS,ring:[0;3],
        init:PSP_READY|INIT_GPCOM,destroy:PSP_READY|DESTROY,events:[0;3],n:0}}
    #[test] fn acknowledged_lifecycle(){
        let mut p=fake();let r=exercise(&mut p,0xf400000000,4);
        assert_eq!(r.stage,Stage::Retired);assert_eq!(p.events,[1,2,3]);
        assert_eq!(r.error,None);
    }
    #[test] fn no_destroy_after_failed_init(){
        let mut p=fake();p.init=0;let r=exercise(&mut p,0xf400000000,2);
        assert_eq!(r.stage,Stage::Init);assert_eq!(r.error,Some(Error::Timeout));assert_eq!(p.events,[1,2,0]);
        let mut p=fake();p.ring[2]=4096;
        assert_eq!(exercise(&mut p,0xf400000000,2).stage,Stage::Admission);assert_eq!(p.n,0);
    }
    #[test] fn delayed_prior_response_does_not_fake_completion(){
        struct Delayed{inner:Fake,prior:Option<u32>,stale:bool}
        impl Port for Delayed{
            fn read(&mut self,r:u32)->u32{
                if r==PSP_STATUS{
                    if let Some(v)=self.prior{
                        if !self.stale{self.prior=None;}
                        return v;
                    }
                }
                self.inner.read(r)
            }
            fn set_ring(&mut self,mc:u64){self.inner.set_ring(mc);}
            fn issue_init(&mut self){self.prior=Some(self.inner.status);self.inner.issue_init();}
            fn issue_destroy(&mut self){self.prior=Some(self.inner.status);self.inner.issue_destroy();}
        }
        let mut p=Delayed{inner:fake(),prior:None,stale:false};
        assert_eq!(exercise(&mut p,0xf400000000,4).stage,Stage::Retired);
        let mut p=Delayed{inner:fake(),prior:None,stale:true};
        let r=exercise(&mut p,0xf400000000,4);
        assert_eq!(r.stage,Stage::Init);assert_eq!(r.error,Some(Error::Timeout));
        assert_eq!(p.inner.events,[1,2,0]);
    }
    #[test] fn reject_failed_destroy(){
        let mut p=fake();p.destroy=PSP_READY|DESTROY|5;
        let r=exercise(&mut p,0xf400000000,2);
        assert_eq!(r.stage,Stage::Destroy);assert_eq!(r.error,Some(Error::Rejected(5)));
    }
}
