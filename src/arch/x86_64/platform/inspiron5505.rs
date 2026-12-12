//! Compile-time target profile, not SMBIOS model verification.
//! Inventory only; no device enablement, DMA or firmware writes.
use mirage_platform::{PlatformRegistry, MAX_PLATFORM_DEVICE_EVENTS};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Inventory {
    pub ax200: bool,
    pub other_wireless: bool,
    pub amd_display: bool,
    pub nvme: bool,
    pub hda: bool,
    pub xhci: bool,
    pub smbus: bool,
}
impl Inventory {
    pub fn observe(&mut self, vendor: u16, device: u16, class: u8, subclass: u8, interface: u8) {
        match (class, subclass, interface) {
            (2, 0x80, _) if vendor == 0x8086 && device == 0x2723 => self.ax200 = true,
            (2, 0x80, _) => self.other_wireless = true,
            (3, _, _) if vendor == 0x1022 || vendor == 0x1002 => self.amd_display = true,
            (1, 8, 2) => self.nvme = true,
            (4, 3, _) => self.hda = true,
            (12, 3, 0x30) => self.xhci = true,
            (12, 5, _) => self.smbus = true,
            _ => {}
        }
    }
}
pub fn report(registry: &PlatformRegistry<MAX_PLATFORM_DEVICE_EVENTS>) {
    let mut inventory = Inventory::default();
    registry.platform_iter_pci(|d| {
        if let (Some(v), Some(id), Some(c), Some(s), Some(i)) =
            (d.vendor_id, d.device_id, d.class_code, d.subclass, d.prog_if) {
            inventory.observe(v,id,c,s,i);
        }
    });
    crate::kprintln!("[inspiron5505] target profile enabled; system model not verified");
    crate::kprintln!("[inspiron5505] PCI candidates: {:?}", inventory);
    crate::kprintln!("[inspiron5505] HDA codec, touchpad, Bluetooth, battery and panel require separate discovery");
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inventory_does_not_assume_optional_hardware() {
        let mut i=Inventory::default();
        i.observe(0x8086,0x2723,2,0x80,0);
        i.observe(0x1002,0x1636,3,0,0);
        i.observe(0x144d,0xa808,1,8,2);
        assert!(i.ax200 && i.amd_display && i.nvme);
        assert!(!i.hda && !i.xhci && !i.other_wireless);
    }
}
