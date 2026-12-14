# AMD firmware console, phase 1

The early console uses the bootloader's existing 32-bit scanout.
After heap initialization, it attempts a bounded (32 MiB maximum)
RAM shadow allocation. If unavailable, direct volatile scanout remains
functional. No PCI configuration writes, BAR sizing, GPU register
programming, firmware loading, DMA or modesets occur.

The shadow stores packed pixels in a circular scanline buffer. A scroll
advances its origin and clears only the newly exposed rows, rather than
copying the full framebuffer in RAM or reading the scanout aperture.
Glyph foreground/background are encoded once per glyph. Terminal writes
coalesce dirty rectangles and present at the end of the write, using
aligned volatile 32-bit stores where possible. Pitch padding is preserved.
A scroll still requires a full visible scanout write; this is not a
page flip and is not synchronized to vertical blank.

The optional hw-amdgpu integration reports Radeon PCI identity (1002:1636
Renoir, 1002:1638 Cezanne) and already-enumerated BAR bases. Presence
does not prove the boot framebuffer belongs to that adapter. The display
engine and modeset ownership remain with firmware.

Host regression tests:
    cargo test --lib --features hw-amdgpu framebuffer_console

QEMU exercises the generic fast path:
    make qemu-smp-qfs-mtss-next SMP_CPUS=6 QFS_ROOT_IMAGE=build/qfs-full-test.img

Physical Inspiron profile (without destructive disk writes):
    make inspiron5505-smp-mtss-iso

Expected diagnostic:
    [FB-CONSOLE] circular RAM shadow, batched 32-bit scanout

On supported physical AMD hardware with a framebuffer:
    [AMDGPU-CONSOLE] Renoir PCI 1002:1636 FirmwareShadow

A physical GPU driver will still need a scoped cache/PAT manager that
handles conflicting aliases, device-specific DCN/SMU/PSP setup and
firmware validation, display ownership, and a protected SDMA/GFX command
ring with GPU-visible memory, fence timeouts and reset recovery.
Neither GPU acceleration nor tear-free rendering is claimed in phase 1.
