//! PSP 12.0 GPCOM lifecycle and one fixed, read-only firmware query.
//! No firmware upload or arbitrary command submission.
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
pub enum Stage { Admission, Address, Init, Frame, Completion, Destroy, Retired }
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Report {pub stage:Stage,pub init:Option<u32>,pub destroy:Option<u32>,pub error:Option<Error>}
fn wait(p:&mut impl Port,cmd:u32,polls:usize)->Result<u32,(Error,u32)>{
    let mut last=0;
    for _ in 0..polls{
        last=p.read(PSP_STATUS);
        if last==u32::MAX{return Err((Error::Unavailable,last));}
        if last&PSP_READY!=0{
            if last&0x7fff_0000!=cmd{return Err((Error::Inconsistent,last));}
            if last&0xffff!=0{return Err((Error::Rejected(last as u16),last));}
            return Ok(last);
        }
        core::hint::spin_loop();
    }
    Err((Error::Timeout,last))
}
// Caller holds mailbox ownership, with dedicated verified local VRAM
// pages kept quarantined for the boot, even after rejection or timeout.
fn initialize(p:&mut impl Port,mc:u64,polls:usize)->Report{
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
    if [p.read(PSP_RING_LO),p.read(PSP_RING_HI),p.read(PSP_RING_SIZE)]
        !=[mc as u32,(mc>>32)as u32,RING_BYTES]{
        r.error=Some(Error::Inconsistent);return r;
    }
    r.stage=Stage::Init;
    p.issue_init();
    match wait(p,INIT_GPCOM,polls){
        Ok(v)=>r.init=Some(v),
        Err((e,v))=>{r.init=Some(v);r.error=Some(e);}
    }
    r
}
fn destroy(p:&mut impl Port,r:&mut Report,polls:usize){
    if r.error.is_some(){return;}
    r.stage=Stage::Destroy;
    p.issue_destroy();
    match wait(p,DESTROY,polls){
        Ok(v)=>r.destroy=Some(v),
        Err((e,v))=>{r.destroy=Some(v);r.error=Some(e);return;}
    }
    r.stage=Stage::Retired;
}
/// Empty ring lifecycle, no command or DMA proof.
pub fn exercise(p:&mut impl Port,mc:u64,polls:usize)->Report{
    let mut r=initialize(p,mc,polls);
    destroy(p,&mut r,polls);
    r
}

pub const FRAME_WORDS:usize=16;
pub const COMMAND_WORDS:usize=256;
pub const RESPONSE_STATUS_WORD:usize=216;
pub const RESPONSE_UNWRITTEN:u32=u32::MAX;
pub const TEST_FENCE:u32=0x4d_47_50_01;
const GET_FW_ATTESTATION:u32=0x0f;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Pages{pub ring:u64,pub command:u64,pub fence:u64}
impl Pages{
    pub fn valid(self)->bool{
        let p=[self.ring,self.command,self.fence];
        p.iter().all(|&a|a!=0&&a&4095==0&&a<1<<48)
            &&p[0]!=p[1]&&p[0]!=p[2]&&p[1]!=p[2]
    }
}
/// Encode an original fixed PSP kernel-mode frame and 1 KiB query buffer.
/// Addresses are GPU MC addresses of admitted pages, not CPU pointers.
/// The legacy GPCOM frame's optional size and RBI-only words stay zero.
pub fn query_packet(p:Pages)->Result<([u32;FRAME_WORDS],[u32;COMMAND_WORDS]),Error>{
    if !p.valid(){return Err(Error::Range);}
    let mut frame=[0;FRAME_WORDS];
    frame[0]=p.command as u32;frame[1]=(p.command>>32)as u32;
    frame[3]=p.fence as u32;frame[4]=(p.fence>>32)as u32;
    frame[5]=TEST_FENCE;
    let mut cmd=[0;COMMAND_WORDS];
    cmd[0]=1024;cmd[1]=1;cmd[2]=GET_FW_ATTESTATION;
    cmd[RESPONSE_STATUS_WORD]=RESPONSE_UNWRITTEN;
    Ok((frame,cmd))
}
pub trait CommandPort:Port{
    /// Write only the dedicated ring/command/fence CPU mappings,
    /// set fence to zero and flush all writes before returning.
    fn prepare(&mut self,frame:&[u32;FRAME_WORDS],command:&[u32;COMMAND_WORDS])->Result<(),Error>;
    fn publish(&mut self,wptr_dwords:u32);
    /// Invalidate CPU aliases before reading PSP-written values.
    fn completion(&mut self)->(u32,u32);
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct CommandReport{
    pub lifecycle:Report,pub published:bool,pub completed:bool,
    pub fence:u32,pub rptr:u32,pub status:u32,
}
impl CommandReport{
    pub fn passed(self)->bool{
        self.completed&&self.lifecycle.stage==Stage::Retired
            &&self.lifecycle.error.is_none()&&self.status==0
    }
}
/// One read-only management query, proving the PSP fetched a frame and
/// wrote the unique fence. The returned attestation address is never used.
/// A completion/status failure does not enable other engines. Do not
/// destroy or reuse memory while completion remains uncertain.
pub fn exercise_command(p:&mut impl CommandPort,pages:Pages,polls:usize)->CommandReport{
    let initial=Report{stage:Stage::Admission,init:None,destroy:None,error:None};
    let mut r=CommandReport{lifecycle:initial,published:false,completed:false,
        fence:0,rptr:0,status:RESPONSE_UNWRITTEN};
    let (frame,cmd)=match query_packet(pages){
        Ok(packet)=>packet,Err(e)=>{r.lifecycle.error=Some(e);return r;}
    };
    r.lifecycle=initialize(p,pages.ring,polls);
    if r.lifecycle.error.is_some(){return r;}
    r.lifecycle.stage=Stage::Frame;
    if p.read(GPCOM_WPTR)!=0||p.read(GPCOM_RPTR)!=0{
        r.lifecycle.error=Some(Error::Inconsistent);return r;
    }
    if let Err(e)=p.prepare(&frame,&cmd){r.lifecycle.error=Some(e);return r;}
    if p.completion()!=(0,RESPONSE_UNWRITTEN){
        r.lifecycle.error=Some(Error::Inconsistent);return r;
    }
    let next=FRAME_WORDS as u32;
    p.publish(next);
    r.published=true;r.lifecycle.stage=Stage::Completion;
    if p.read(GPCOM_WPTR)!=next{r.lifecycle.error=Some(Error::Inconsistent);return r;}
    for _ in 0..polls{
        (r.fence,r.status)=p.completion();
        r.rptr=p.read(GPCOM_RPTR);
        if (r.fence!=0&&r.fence!=TEST_FENCE)||(r.rptr!=0&&r.rptr!=next){
            r.lifecycle.error=Some(Error::Inconsistent);return r;
        }
        if r.fence==TEST_FENCE&&r.rptr==next{
            // Read again after the consumed-pointer and fence observation.
            (r.fence,r.status)=p.completion();
            if r.fence!=TEST_FENCE{r.lifecycle.error=Some(Error::Inconsistent);return r;}
            r.completed=true;
            break;
        }
        core::hint::spin_loop();
    }
    if !r.completed{r.lifecycle.error=Some(Error::Timeout);return r;}
    // Even a rejected command can have a proved transport completion.
    // Retire only the acknowledged, consumed ring.
    destroy(p,&mut r.lifecycle,polls);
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
    struct CommandFake{ring:Fake,prepared:bool,wptr:u32,rptr:u32,fence:u32,status:u32,complete:bool,reply:u32}
    impl Port for CommandFake{
        fn read(&mut self,r:u32)->u32{match r{
            GPCOM_WPTR=>self.wptr,GPCOM_RPTR=>self.rptr,_=>self.ring.read(r)}}
        fn set_ring(&mut self,mc:u64){self.ring.set_ring(mc);}
        fn issue_init(&mut self){self.ring.issue_init();}
        fn issue_destroy(&mut self){self.ring.issue_destroy();}
    }
    impl CommandPort for CommandFake{
        fn prepare(&mut self,frame:&[u32;FRAME_WORDS],cmd:&[u32;COMMAND_WORDS])->Result<(),Error>{
            assert_eq!(frame[5],TEST_FENCE);assert_eq!(cmd[2],GET_FW_ATTESTATION);
            self.prepared=true;Ok(())
        }
        fn publish(&mut self,w:u32){
            assert!(self.prepared);self.wptr=w;
            if self.complete{self.rptr=w;self.fence=TEST_FENCE;self.status=self.reply;}
        }
        fn completion(&mut self)->(u32,u32){(self.fence,self.status)}
    }
    fn command_fake()->CommandFake{CommandFake{ring:fake(),prepared:false,wptr:0,rptr:0,
        fence:0,status:RESPONSE_UNWRITTEN,complete:true,reply:0}}
    fn pages()->Pages{Pages{ring:0xf400000000,command:0xf400001000,fence:0xf400002000}}
    #[test] fn fixed_command_and_layout(){
        let (f,c)=query_packet(pages()).unwrap();
        assert_eq!(&f[..6],&[0x1000,0xf4,0,0x2000,0xf4,TEST_FENCE]);
        assert!(f[6..].iter().all(|&v|v==0));
        assert_eq!(&c[..3],&[1024,1,0x0f]);assert_eq!(c[216],u32::MAX);
        assert!(query_packet(Pages{command:pages().ring,..pages()}).is_err());
        assert!(query_packet(Pages{fence:1,..pages()}).is_err());
    }
    #[test] fn command_retirement_requires_fence_and_consumption(){
        let mut p=command_fake();
        let r=exercise_command(&mut p,pages(),4);
        assert!(r.passed());assert_eq!(r.rptr,16);assert_eq!(p.ring.events,[1,2,3]);
        let mut p=command_fake();p.complete=false;
        let r=exercise_command(&mut p,pages(),4);
        assert!(!r.passed());assert_eq!(r.lifecycle.error,Some(Error::Timeout));
        assert_eq!(p.ring.events,[1,2,0]); // never destroy an uncertain ring
        let mut p=command_fake();p.reply=0x100;
        let r=exercise_command(&mut p,pages(),4);
        assert!(r.completed);assert!(!r.passed());assert_eq!(p.ring.events,[1,2,3]);
        let mut p=command_fake();p.fence=TEST_FENCE;
        let r=exercise_command(&mut p,pages(),4);
        assert!(!r.published);assert!(!r.passed());assert_eq!(p.ring.events,[1,2,0]);
    }
    #[test] fn reject_failed_destroy(){
        let mut p=fake();p.destroy=PSP_READY|DESTROY|5;
        let r=exercise(&mut p,0xf400000000,2);
        assert_eq!(r.stage,Stage::Destroy);assert_eq!(r.error,Some(Error::Rejected(5)));
    }
}
