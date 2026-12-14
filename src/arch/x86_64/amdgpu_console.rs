//! Read-only AMD display attachment for the firmware-console stage.
//!
//! Firmware retains the scanout mode and display-engine ownership. This
//! module deliberately does not touch PCI command bits, BAR sizing, GPU
//! registers, clocks, firmware, DMA, or display timing.

use crate::arch::x86_64::framebuffer_console;
use mirage_platform::PlatformDevice;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsoleAttachment {
    Unsupported,
    NoFramebuffer,
    FirmwareDirect,
    FirmwareShadow,
}

fn supported(device: PlatformDevice) -> bool {
    device.vendor_id == Some(0x1002)
        && matches!(device.device_id, Some(0x1636 | 0x1638))
        && device.class_code == Some(0x03)
}

/// Attach only to the existing boot display path. PCI inventory does not
/// prove that a particular framebuffer belongs to this GPU; do not infer
/// aperture sizes or reprogram a device based on this observation.
pub fn attach(device: PlatformDevice, framebuffer_present: bool) -> ConsoleAttachment {
    if !supported(device) { return ConsoleAttachment::Unsupported; }
    if !framebuffer_present { return ConsoleAttachment::NoFramebuffer; }
    if framebuffer_console::shadow_scanout_active() {
        ConsoleAttachment::FirmwareShadow
    } else {
        ConsoleAttachment::FirmwareDirect
    }
}

pub fn report(device: PlatformDevice, framebuffer_present: bool) {
    let attachment=attach(device,framebuffer_present);
    let name=match device.device_id {
        Some(0x1636) => "Renoir",
        Some(0x1638) => "Cezanne",
        _ => "unknown",
    };
    crate::kprintln!("[AMDGPU-CONSOLE] {} PCI {:04x}:{:04x} {:?}",
        name,device.vendor_id.unwrap_or(0),device.device_id.unwrap_or(0),attachment);
    for bar in device.bars.iter().flatten() {
        if bar.is_mmio && bar.is_present() {
            crate::kprintln!("[AMDGPU-CONSOLE] BAR{} base={:#x} prefetchable={} 64bit={}",
                bar.index,bar.base,bar.prefetchable,bar.is_64bit);
        }
    }
    crate::kprintln!("[AMDGPU-CONSOLE] firmware scanout retained; no GPU engine or modeset ownership");
}
