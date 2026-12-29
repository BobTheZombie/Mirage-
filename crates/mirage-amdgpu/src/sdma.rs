//! SDMA4 linear-copy command ring and IRQ-retired fences. No CPU copy fallback.
//! A concrete port must be bound only AFTER trusted GMC/PSP/SDMA/IH bring-up.
use crate::offload_packets::{sdma_copy_packet,GpuRange};

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Error { Invalid, Busy, Faulted, Exhausted, Io }
/// One copy, 32-bit writeback fence, interrupt trap, and alignment NOPs.
/// A single outstanding fence prevents writeback slot reuse or sequence ABA.
pub fn commands(src:GpuRange,src_offset:u64,dst:GpuRange,dst_offset:u64,
    bytes:u64,fence_addr:u64,sequence:u32)->Result<[u32;16],Error> {
    if sequence==0||fence_addr==0||fence_addr&3!=0||fence_addr>=1<<48 {
        return Err(Error::Invalid);
    }
    let packet=sdma_copy_packet(src,src_offset,dst,dst_offset,bytes).map_err(|_|Error::Invalid)?;
    let mut words=[0;16];
    words[..7].copy_from_slice(&packet);
    words[7..13].copy_from_slice(&[5,fence_addr as u32,(fence_addr>>32) as u32,sequence,6,0]);
    Ok(words)
}

/// Kernel-private device boundary: all buffers must be owned, DMA mapped and
/// coherent. The port validates *physical* aliasing and fence/ring exclusion.
/// The IH dispatcher acknowledges and filters the actual SDMA trap source
/// before calling on_trap; a timer or simulated callback is not an IRQ.
pub trait Port {
    fn validate_copy(&self,src:GpuRange,src_offset:u64,dst:GpuRange,dst_offset:u64,bytes:u64)->bool;
    fn write_word(&mut self,index:usize,value:u32);
    fn publish(&mut self,write_bytes:u64)->Result<(),Error>;
    fn read_fence(&self)->u32;
}
pub struct Ring {
    capacity:usize, write_words:u64, last:u32, pending:Option<u32>,
    completed:u32, interrupts:u64, faulted:bool, fence_addr:u64,
}
impl Ring {
    /// Requires a zeroed idle hardware ring and zero fence slot. Calling this
    /// constructor alone does not initialize or start the hardware.
    pub fn new(capacity:usize,fence_addr:u64)->Result<Self,Error>{
        if capacity<32||capacity>16384||!capacity.is_power_of_two()||
            fence_addr==0||fence_addr&3!=0||fence_addr>=1<<48{return Err(Error::Invalid);}
        Ok(Self{capacity,write_words:0,last:0,pending:None,completed:0,
            interrupts:0,faulted:false,fence_addr})
    }
    pub fn submit(&mut self,p:&mut impl Port,src:GpuRange,src_offset:u64,
        dst:GpuRange,dst_offset:u64,bytes:u64)->Result<u32,Error>{
        if self.faulted{return Err(Error::Faulted);}
        if self.pending.is_some(){return Err(Error::Busy);}
        if !p.validate_copy(src,src_offset,dst,dst_offset,bytes){return Err(Error::Invalid);}
        let seq=self.last.checked_add(1).ok_or(Error::Exhausted)?;
        let end=self.write_words.checked_add(16).ok_or(Error::Exhausted)?;
        let write_bytes=end.checked_mul(4).ok_or(Error::Exhausted)?;
        let words=commands(src,src_offset,dst,dst_offset,bytes,self.fence_addr,seq)?;
        for (i,w) in words.into_iter().enumerate(){
            p.write_word(((self.write_words+i as u64)&(self.capacity as u64-1))as usize,w);
        }
        // Record the pending operation before notifying the engine. Caller
        // serializes IRQ delivery and submission for the same ring.
        self.last=seq;self.pending=Some(seq);self.write_words=end;
        if p.publish(write_bytes).is_err(){self.faulted=true;return Err(Error::Io);}
        Ok(seq)
    }
    /// Only called for this ring's decoded hardware trap interrupt. Missing
    /// or stale writebacks do not retire DMA resources. No polling success.
    pub fn on_trap(&mut self,p:&impl Port)->Option<u32>{
        self.interrupts=self.interrupts.saturating_add(1);
        if self.faulted{return None;}
        let seq=self.pending?;
        let actual=p.read_fence();
        if actual!=seq {
            if actual>seq {self.faulted=true;}
            return None;
        }
        self.pending=None;self.completed=seq;Some(seq)
    }
    /// Dispatch a decoded IH v4 vector for the exclusively owned SDMA0
    /// queue. The hardware ISR must read the vector from its DMA ring and
    /// acknowledge the read pointer separately, even if unrelated.
    pub fn on_ih_vector(&mut self,p:&impl Port,words:[u32;8],ring:u8,vmid:u8)->Option<u32>{
        if !crate::renoir::sdma0_trap(words,ring,vmid){return None;}
        self.on_trap(p)
    }
    /// Timeout/fault quarantine: caller must keep DMA resources pinned until
    /// engine halt/reset and IOMMU teardown are independently confirmed.
    pub fn quarantine(&mut self){self.faulted=true;}
    pub fn completed(&self)->u32{self.completed}
    pub fn interrupts(&self)->u64{self.interrupts}
    pub fn pending(&self)->Option<u32>{self.pending}
    pub fn faulted(&self)->bool{self.faulted}
}

#[cfg(test)]
mod tests{
    use super::*;
    struct Fake{words:[u32;32],doorbell:u64,fence:u32,allow:bool,fail:bool}
    impl Port for Fake{
        fn validate_copy(&self,_:GpuRange,_:u64,_:GpuRange,_:u64,_:u64)->bool{self.allow}
        fn write_word(&mut self,i:usize,v:u32){self.words[i]=v;}
        fn publish(&mut self,v:u64)->Result<(),Error>{self.doorbell=v;if self.fail{Err(Error::Io)}else{Ok(())}}
        fn read_fence(&self)->u32{self.fence}
    }
    #[test]
    fn hardware_packet_protocol_and_irq_retirement(){
        let mut p=Fake{words:[0;32],doorbell:0,fence:0,allow:true,fail:false};
        let a=GpuRange::new(0x200000,4096).unwrap();let b=GpuRange::new(0x202000,4096).unwrap();
        let mut r=Ring::new(32,0x204000).unwrap();
        assert_eq!(r.submit(&mut p,a,0,b,0,4096),Ok(1));
        assert_eq!(&p.words[..13],&[1,4095,0,0x200000,0,0x202000,0,5,0x204000,0,1,6,0]);
        assert_eq!(p.doorbell,64);
        assert_eq!(r.submit(&mut p,a,0,b,0,1),Err(Error::Busy));
        assert_eq!(r.on_trap(&p),None);p.fence=1;
        assert_eq!(r.completed(),0);
        assert_eq!(r.on_ih_vector(&p,[0;8],0,0),None);
        assert_eq!(r.pending(),Some(1));
        let mut iv=[0;8];iv[0]=0x0000_e008u32.to_le();
        assert_eq!(r.on_ih_vector(&p,iv,0,0),Some(1));
        assert_eq!(r.on_trap(&p),None);
        for seq in 2..=3 {
            assert_eq!(r.submit(&mut p,a,0,b,0,1),Ok(seq));p.fence=seq;
            assert_eq!(r.on_trap(&p),Some(seq));
        }
        assert_eq!(p.doorbell,192);assert_eq!(p.words[10],3);
        p.allow=false;assert_eq!(r.submit(&mut p,a,0,b,0,1),Err(Error::Invalid));
        p.allow=true;p.fail=true;assert_eq!(r.submit(&mut p,a,0,b,0,1),Err(Error::Io));
        assert_eq!(r.pending(),Some(4));p.fence=4;assert_eq!(r.on_trap(&p),None);
        assert_eq!(r.submit(&mut p,a,0,b,0,1),Err(Error::Faulted));
    }
}
