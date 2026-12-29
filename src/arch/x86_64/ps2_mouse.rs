//! Standard PS/2 relative pointer byte stream (3-byte and ID 3/4 packets).
use crate::kernel::input::RelativePointer;

#[derive(Clone, Copy)]
pub struct Ps2MouseDecoder {
    packet:[u8;4], used:usize, size:usize,
}
impl Ps2MouseDecoder {
    pub const fn new(size:usize)->Self{Self{packet:[0;4],used:0,size}}
    pub fn reset_packet(&mut self){self.used=0;}
    pub fn feed(&mut self,byte:u8)->Option<RelativePointer>{
        // Bit 3 is always set in the first byte. Never interpret keyboard
        // bytes or bytes outside the auxiliary stream as packet data.
        if self.used==0 && byte&8==0{return None;}
        self.packet[self.used]=byte;self.used+=1;
        if self.used<self.size{return None;}
        self.used=0;
        let h=self.packet[0];
        let signed=|v:u8,negative:bool|i16::from(v)-if negative{256}else{0};
        // Overflow means the axis delta is unavailable; still report buttons.
        let dx=if h&0x40==0{signed(self.packet[1],h&0x10!=0)}else{0};
        let dy=if h&0x80==0{-signed(self.packet[2],h&0x20!=0)}else{0};
        Some(RelativePointer{buttons:h&7,dx,dy})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn ps2_signed_motion_and_buttons(){
        let mut m=Ps2MouseDecoder::new(3);
        assert!(m.feed(0).is_none());assert!(m.feed(0x39).is_none());assert!(m.feed(0xfe).is_none());
        assert_eq!(m.feed(0xfb),Some(RelativePointer{buttons:1,dx:-2,dy:5}));
        m.feed(0x0a);m.feed(255);assert_eq!(m.feed(255),Some(RelativePointer{buttons:2,dx:255,dy:-255}));
    }
    #[test]fn ps2_overflow_still_releases_and_wheel_byte_is_consumed(){
        let mut m=Ps2MouseDecoder::new(4);
        m.feed(0xc8);m.feed(0xff);assert!(m.feed(0xff).is_none());
        assert_eq!(m.feed(0x08),Some(RelativePointer{buttons:0,dx:0,dy:0}));
        m.feed(0x09);m.reset_packet();m.feed(0x0c);m.feed(0);m.feed(0);
        assert_eq!(m.feed(0),Some(RelativePointer{buttons:4,dx:0,dy:0}));
    }
}
