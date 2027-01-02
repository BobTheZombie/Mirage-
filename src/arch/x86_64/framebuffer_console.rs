//! Early linear-framebuffer diagnostics for x86_64 Limine boots.
//!
//! This is a boot-console mechanism only.  The supervised display stack still
//! owns long-lived graphics policy once `displayd` and driver services exist.

use core::fmt::{self, Write};
#[cfg(all(not(test),not(feature="qfs-std"),target_os="none"))]
use alloc::vec::Vec;
#[cfg(any(test,feature="qfs-std",not(target_os="none")))]
use std::vec::Vec;

use mirage_fb::{BootFramebuffer, FramebufferMode, PixelFormat, PixelMasks};

use crate::arch::x86_64::boot::{BootInfo, FramebufferInfo};
use crate::kernel::sync::SpinLock;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const DEFAULT_FOREGROUND: (u8, u8, u8) = (0xff, 0xff, 0xff);
const DEFAULT_BACKGROUND: (u8, u8, u8) = (0x00, 0x00, 0x00);

/// RGB color used by the early framebuffer text renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RgbColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl RgbColor {
    pub const WHITE: Self = Self::new(0xff, 0xff, 0xff);
    pub const GRAY: Self = Self::new(0xb0, 0xb0, 0xb0);
    pub const DARK_GRAY: Self = Self::new(0x60, 0x60, 0x60);
    pub const GREEN: Self = Self::new(0x40, 0xff, 0x40);
    pub const BRIGHT_GREEN: Self = Self::new(0x80, 0xff, 0x80);
    pub const YELLOW: Self = Self::new(0xff, 0xd7, 0x40);
    pub const RED: Self = Self::new(0xff, 0x40, 0x40);
    pub const CYAN: Self = Self::new(0x40, 0xff, 0xff);
    pub const BLUE: Self = Self::new(0x40, 0x80, 0xff);
    pub const MAGENTA: Self = Self::new(0xff, 0x40, 0xff);

    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    const fn tuple(self) -> (u8, u8, u8) {
        (self.red, self.green, self.blue)
    }
}
const CELL_WIDTH: usize = 8;
const CELL_HEIGHT: usize = 8;
const TAB_WIDTH: usize = 4;
// Bound allocation even if firmware advertises a huge mode. Two packed
// 32-bit buffers at 1080p cost ~16 MiB; no allocation is required for the
// direct-render fallback. The heap is ready before console initialization.
const MAX_SHADOW_PIXELS: usize = 3840 * 2160;

static CONSOLE: SpinLock<Option<FramebufferConsole>> = SpinLock::new(None);
static BOOT_UI_CLEARED: AtomicBool = AtomicBool::new(false);
static RENDER_MODE: AtomicU8 = AtomicU8::new(BootRenderMode::MilestoneUi as u8);

/// Explicit framebuffer ownership mode during early boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BootRenderMode {
    /// Default fast live milestone table. Normal log lines do not draw here.
    MilestoneUi = 0,
    /// Explicit raw framebuffer console mode.
    FramebufferConsole = 1,
    /// Panic/fatal fault screen owns the framebuffer.
    FailureScreen = 2,
    /// Interactive debug shell owns the framebuffer console.
    DebugShell = 3,
    /// Verbose diagnostic mode mirrors boot logs to framebuffer.
    VerboseFramebufferLog = 4,
    /// Foreground userspace console; normal kernel logs remain serial-only.
    Terminal = 5,
}

impl BootRenderMode {
    const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::FramebufferConsole,
            2 => Self::FailureScreen,
            3 => Self::DebugShell,
            4 => Self::VerboseFramebufferLog,
            5 => Self::Terminal,
            _ => Self::MilestoneUi,
        }
    }
}

/// Current framebuffer renderer mode. Defaults to the milestone boot UI.
pub fn render_mode() -> BootRenderMode {
    BootRenderMode::from_u8(RENDER_MODE.load(Ordering::SeqCst))
}

/// Select a new framebuffer renderer owner.
pub fn set_render_mode(mode: BootRenderMode) {
    RENDER_MODE.store(mode as u8, Ordering::SeqCst);
}

/// True when normal log lines may be mirrored into the framebuffer text console.
pub fn framebuffer_log_overlay_enabled() -> bool {
    matches!(
        render_mode(),
        BootRenderMode::FramebufferConsole
            | BootRenderMode::DebugShell
            | BootRenderMode::VerboseFramebufferLog
            | BootRenderMode::FailureScreen
    )
}

/// True when the milestone UI owns the boot framebuffer.
pub fn milestone_ui_active() -> bool {
    matches!(render_mode(), BootRenderMode::MilestoneUi)
}

/// Initialize the early framebuffer console from Limine boot information.
///
/// The caller must invoke this only after the framebuffer virtual address in
/// [`BootInfo`] is mapped in the active page tables. On Mirage's x86_64 path,
/// `init_architecture` calls this after `setup_memory_layout` installs the early
/// framebuffer mapping.
pub fn init_from_boot_info(
    boot_info: &BootInfo,
) -> Result<Option<FramebufferInfo>, FramebufferConsoleError> {
    let Some(framebuffer) = boot_info.framebuffer else {
        return Ok(None);
    };

    let mut console = FramebufferConsole::new(framebuffer)?;
    console.clear(DEFAULT_BACKGROUND);
    if framebuffer_log_overlay_enabled() {
        let _ = console.write_str("GNU/Mirage framebuffer console ready\n");
    }
    console.present();
    *CONSOLE.lock() = Some(console);
    Ok(Some(framebuffer))
}

/// Write formatted text to the framebuffer console if it has been initialized.
///
/// Serial remains the authoritative early diagnostic path; this helper is for
/// callers that explicitly want best-effort framebuffer fanout.
pub fn early_print(args: fmt::Arguments<'_>) {
    if let Some(console) = CONSOLE.lock().as_mut() {
        let _ = console.write_fmt(args);
        console.present();
    }
}

/// Write UTF-8 text bytes to the framebuffer console if it is available.
///
/// This is intentionally independent from the serial console path: an absent or
/// invalid framebuffer makes this a no-op and never prevents serial diagnostics.
pub fn write_str(text: &str) {
    write_colored(text, RgbColor::WHITE);
}

/// Write UTF-8 text bytes using the supplied foreground color.
pub fn write_colored(text: &str, foreground: RgbColor) {
    if let Some(console) = CONSOLE.lock().as_mut() {
        let previous = console.foreground;
        console.foreground = foreground.tuple();
        let _ = console.write_str(text);
        console.foreground = previous;
        console.present();
    }
}

/// Write an aligned status line with a color selected from a boot state.
pub fn write_status(label: &str, value: &str, state: crate::kernel::boot_status::BootState) {
    let color = match state {
        crate::kernel::boot_status::BootState::Ok => RgbColor::GREEN,
        crate::kernel::boot_status::BootState::Online => RgbColor::BRIGHT_GREEN,
        crate::kernel::boot_status::BootState::Enabled => RgbColor::CYAN,
        crate::kernel::boot_status::BootState::Detected => RgbColor::BLUE,
        crate::kernel::boot_status::BootState::Started => RgbColor::WHITE,
        crate::kernel::boot_status::BootState::Pending => RgbColor::YELLOW,
        crate::kernel::boot_status::BootState::Stub => RgbColor::MAGENTA,
        crate::kernel::boot_status::BootState::Skipped => RgbColor::DARK_GRAY,
        crate::kernel::boot_status::BootState::Failed => RgbColor::RED,
        crate::kernel::boot_status::BootState::Registered => RgbColor::GRAY,
    };

    if let Some(console) = CONSOLE.lock().as_mut() {
        let previous = console.foreground;
        console.foreground = RgbColor::GRAY.tuple();
        let _ = write!(console, "{:<12} [ ", label);
        console.foreground = color.tuple();
        let _ = console.write_str(value);
        console.foreground = RgbColor::GRAY.tuple();
        let _ = console.write_str(" ]");
        console.foreground = RgbColor::WHITE.tuple();
        let _ = console.write_str("\n");
        console.foreground = previous;
        console.present();
    }
}

/// Try to write UTF-8 text bytes to the framebuffer console without blocking.
///
/// Panic diagnostics use this helper after serial output so a panic that occurs
/// while the framebuffer console lock is already held cannot deadlock or recurse
/// through the formatted kernel logging macros.
pub fn try_write_str(text: &str) {
    if let Some(mut guard) = CONSOLE.try_lock() {
        if let Some(console) = guard.as_mut() {
            let _ = console.write_str(text);
            console.present();
        }
    }
}

/// Write one byte to the framebuffer console if it is available.
pub fn write_byte(byte: u8) {
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.write_byte(byte);
        console.present();
    }
}

/// Transfer the display only when the authorized terminal actually writes.
pub fn write_terminal(data: &[u8]) {
    if let Some(console) = CONSOLE.lock().as_mut() {
        if matches!(render_mode(), BootRenderMode::FailureScreen | BootRenderMode::DebugShell) { return; }
        if render_mode() != BootRenderMode::Terminal {
            set_render_mode(BootRenderMode::Terminal);
            console.clear(DEFAULT_BACKGROUND);
        }
        for &byte in data {
            match byte {
                0x0c => console.clear(DEFAULT_BACKGROUND),
                0x08 => {
                    if console.cursor_column > 0 { console.cursor_column -= 1; }
                    else if console.cursor_row > 0 { console.cursor_row -= 1; console.cursor_column = console.columns() - 1; }
                }
                b'\n' | b'\r' | b'\t' | 0x20..=0x7e => console.write_byte(byte),
                _ => {}
            }
        }
        console.present();
    }
}

/// TIOCGWINSZ wire layout: rows, columns, x pixels, y pixels (u16).
pub fn terminal_geometry() -> Option<[u16; 4]> {
    CONSOLE.lock().as_ref().map(|c| [
        c.rows().min(u16::MAX as usize) as u16,
        c.columns().min(u16::MAX as usize) as u16,
        c.mode.width().min(u16::MAX as usize) as u16,
        c.mode.height().min(u16::MAX as usize) as u16,
    ])
}

/// Native graphics clients see only geometry, not the framebuffer address.
pub(crate) fn graphics_geometry()->Option<(usize,usize,usize)>{
    CONSOLE.lock().as_ref().map(|c|(c.mode.width(),c.mode.height(),c.mode.pitch()))
}

/// Privileged, bounded BGRX8888 tile presentation to the existing console
/// scanout. This is a software overlay, not an exclusive modeset or GPU flip.
/// Foreground input owners preserve the terminal shadow until lease release.
/// Non-foreground tiles retain the existing console overlay semantics.
pub(crate) fn graphics_blit(owner:u64,x:usize,y:usize,w:usize,h:usize,bytes:&[u8])->bool{
    if !matches!(render_mode(),BootRenderMode::Terminal|BootRenderMode::FramebufferConsole){return false;}
    // Input ownership is the authority for a foreground display lease.
    // Take this snapshot before the console lock to avoid lock inversion.
    let foreground=owner!=0 && crate::kernel::input::grab_owner()==owner;
    let Some(mut guard)=CONSOLE.try_lock() else{return false;};
    if !matches!(render_mode(),BootRenderMode::Terminal|BootRenderMode::FramebufferConsole){return false;}
    let Some(c)=guard.as_mut() else{return false;};
    if c.graphics_owner!=0 && c.graphics_owner!=owner{return false;}
    if foreground{
        if !graphics_overlay(c,x,y,w,h,bytes){return false;}
        c.graphics_owner=owner;
        true
    }else if c.graphics_owner!=0{
        false // this caller lost the foreground lease
    }else{blit_graphics_tile(c,x,y,w,h,bytes)}
}

/// Restore the terminal on explicit input release, foreground loss, exec
/// or process death. Never overwrite an emergency/debug renderer.
pub(crate) fn restore_graphics_owner(owner:u64){
    if owner==0{return;}
    let mut guard=CONSOLE.lock();
    if let Some(c)=guard.as_mut(){
        if c.graphics_owner!=owner{return;}
        c.graphics_owner=0;
        if matches!(render_mode(),BootRenderMode::Terminal|BootRenderMode::FramebufferConsole){
            restore_graphics_pixels(c);
        }
    }
}
fn restore_graphics_pixels(c:&mut FramebufferConsole){
    if let Some(shadow)=c.shadow.as_mut(){
        // The hardware contains the overlay, not the terminal. Force a
        // single full refresh from the continually maintained text shadow.
        shadow.valid=false;
        shadow.mark(DirtyRect{x0:0,y0:0,x1:c.mode.width(),y1:c.mode.height()});
    }else{
        // Without RAM shadow there is no old text to recover. Clear stale
        // game pixels rather than exposing the last game frame.
        c.clear(DEFAULT_BACKGROUND);
    }
    c.present();
}
fn graphics_overlay(c:&mut FramebufferConsole,x:usize,y:usize,w:usize,h:usize,bytes:&[u8])->bool{
    if !valid_graphics_tile(c,x,y,w,h,bytes){return false;}
    let pitch=c.mode.pitch();
    let stride=c.mode.width();
    #[cfg(all(feature="hw-amdgpu-stage3",target_os="none",not(test),not(feature="emergency-boot")))]
    let accelerated=match super::renoir_stage3::present(c.base as u64,x,y,w,h,pitch,bytes,
        |b|c.encode((b[2],b[1],b[0]))){
        Some(true)=>true,
        Some(false)=>{if let Some(shadow)=c.shadow.as_mut(){shadow.valid=false;}return false;},
        None=>false,
    };
    #[cfg(not(all(feature="hw-amdgpu-stage3",target_os="none",not(test),not(feature="emergency-boot"))))]
    let accelerated=false;
    for yy in 0..h{for xx in 0..w{
        let i=(yy*w+xx)*4;
        let word=c.encode((bytes[i+2],bytes[i+1],bytes[i]));
        let offset=(y+yy)*stride+x+xx;
        // The displayed copy tracks real scanout, while shadow.pixels
        // remains the terminal. Preserve differential framebuffer speed.
        let changed=if let Some(shadow)=c.shadow.as_mut(){
            if !shadow.displayed.is_empty(){
                let old=shadow.displayed[offset];shadow.displayed[offset]=word;
                !shadow.valid || old!=word
            }else{true}
        }else{true};
        if changed&&!accelerated{unsafe{write_mmio_pixel(c.base,(y+yy)*pitch+(x+xx)*4,word);}}
    }}
    true
}
fn valid_graphics_tile(c:&FramebufferConsole,x:usize,y:usize,w:usize,h:usize,bytes:&[u8])->bool{
    w!=0 && h!=0 && x.checked_add(w).is_some_and(|v|v<=c.mode.width()) &&
        y.checked_add(h).is_some_and(|v|v<=c.mode.height()) &&
        w.checked_mul(h).and_then(|v|v.checked_mul(4))==Some(bytes.len()) &&
        bytes.len()<=mirage_gpu::runtime::MAX_TRANSFER
}

fn blit_graphics_tile(c:&mut FramebufferConsole,x:usize,y:usize,w:usize,h:usize,bytes:&[u8])->bool{
    if !valid_graphics_tile(c,x,y,w,h,bytes){return false;}
    let stride=c.mode.width();
    let pitch=c.mode.pitch();
    for yy in 0..h{
        for xx in 0..w{
            let i=(yy*w+xx)*4;
            let word=c.encode((bytes[i+2],bytes[i+1],bytes[i]));
            if let Some(shadow)=c.shadow.as_mut(){
                shadow.pixels[(y+yy)*stride+x+xx]=word;
            }else{
                unsafe{write_mmio_pixel(c.base,(y+yy)*pitch+(x+xx)*4,word);}
            }
        }
    }
    if let Some(shadow)=c.shadow.as_mut(){shadow.mark(DirtyRect{x0:x,y0:y,x1:x+w,y1:y+h});}
    c.present();
    true
}

pub fn release_terminal() {
    if render_mode() == BootRenderMode::Terminal {
        set_render_mode(BootRenderMode::FramebufferConsole);
    }
}

/// Defer presentation across the entire boot-status frame, including
/// clearing its old contents. This avoids showing blank/partially rendered
/// lines and avoids writing pixels that are unchanged in the final frame.
pub struct BootUiBatch { active:bool }
pub fn begin_boot_ui_batch()->BootUiBatch {
    let mut active=false;
    if let Some(c)=CONSOLE.lock().as_mut(){
        c.batch_depth=c.batch_depth.saturating_add(1);
        active=true;
    }
    BootUiBatch{active}
}
impl Drop for BootUiBatch {
    fn drop(&mut self){
        if self.active{
            if let Some(c)=CONSOLE.lock().as_mut(){
                c.batch_depth=c.batch_depth.saturating_sub(1);
                c.present();
            }
        }
    }
}

/// Prepare a live boot UI repaint without repeatedly clearing the whole framebuffer.
///
/// The first boot UI frame clears once so stale firmware/console text does not
/// obscure the phase table. Later phase/status refreshes only rewind the text
/// cursor and overwrite the fixed table cells, avoiding the slow full-screen
/// clear/redraw loop that made bare-metal boots appear frame-by-frame.
pub fn prepare_boot_ui_frame() {
    if !milestone_ui_active() {
        return;
    }
    if !BOOT_UI_CLEARED.swap(true, Ordering::SeqCst) {
        clear_for_boot_ui();
        return;
    }
    reset_cursor_to_origin();
}

/// Clear the rectangular text-cell region owned by the live milestone boot UI.
///
/// This intentionally avoids a full-framebuffer clear after the first paint so
/// panic, failure, or debug-shell evidence outside the milestone table survives
/// normal live UI refreshes. The helper is a no-op when another renderer owner
/// has taken the framebuffer.
pub fn clear_boot_ui_region(rows: usize) {
    if !milestone_ui_active() {
        return;
    }
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.cursor_column = 0;
        console.cursor_row = 0;
        let height = rows.saturating_mul(CELL_HEIGHT);
        console.fill_rect(0, 0, console.mode.width(), height, console.background);
        console.present();
    }
}

fn reset_cursor_to_origin() {
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.cursor_column = 0;
        console.cursor_row = 0;
    }
}

/// Controlled clear for the first boot UI paint before framebuffer evidence exists.
pub fn clear_for_boot_ui() {
    if crate::kernel::boot_diagnostics::framebuffer_online()
        && crate::kernel::boot_diagnostics::no_fb_clear_after_boot()
    {
        crate::kernel::boot_diagnostics::log(
            crate::kernel::boot_diagnostics::BootLogLevel::Warn,
            "Framebuffer",
            "boot UI clear suppressed after framebuffer online",
        );
        return;
    }
    crate::kernel::boot_diagnostics::log(
        crate::kernel::boot_diagnostics::BootLogLevel::Info,
        "Framebuffer",
        "clear_for_boot_ui",
    );
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.clear(DEFAULT_BACKGROUND);
        console.present();
    }
}

/// Controlled clear for a deliberate firmware/driver mode switch.
pub fn clear_for_mode_switch() {
    set_render_mode(BootRenderMode::FramebufferConsole);
    crate::kernel::boot_diagnostics::log(
        crate::kernel::boot_diagnostics::BootLogLevel::Warn,
        "Framebuffer",
        "clear_for_mode_switch",
    );
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.clear(DEFAULT_BACKGROUND);
        console.present();
    }
}

/// Controlled clear for explicit debug shell activation.
pub fn clear_for_debug_shell() {
    set_render_mode(BootRenderMode::DebugShell);
    crate::kernel::boot_diagnostics::log(
        crate::kernel::boot_diagnostics::BootLogLevel::Info,
        "Framebuffer",
        "clear_for_debug_shell",
    );
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.clear(DEFAULT_BACKGROUND);
        console.present();
    }
}

/// Deprecated raw clear wrapper. Use an explicit clear_for_* API.
pub fn clear_screen() {
    clear_for_boot_ui();
}

/// Draw one pixel in the active framebuffer mode.
pub fn put_pixel(x: usize, y: usize, color: (u8, u8, u8)) {
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.put_pixel(x, y, color);
        console.present();
    }
}

/// Fill a rectangle, clipped to the active framebuffer dimensions.
pub fn fill_rect(x: usize, y: usize, width: usize, height: usize, color: (u8, u8, u8)) {
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.fill_rect(x, y, width, height, color);
        console.present();
    }
}

/// Scroll the visible framebuffer text area up by one glyph row.
pub fn scroll() {
    if let Some(console) = CONSOLE.lock().as_mut() {
        console.scroll();
        console.present();
    }
}

#[derive(Debug)]
pub enum FramebufferConsoleError {
    AddressUnavailable,
    DimensionOverflow,
    InvalidMask,
    InvalidMode(mirage_fb::FramebufferError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirtyRect { x0:usize, y0:usize, x1:usize, y1:usize }
impl DirtyRect {
    fn union(self,other:Self)->Self {
        Self{x0:self.x0.min(other.x0),y0:self.y0.min(other.y0),
            x1:self.x1.max(other.x1),y1:self.y1.max(other.y1)}
    }
}

/// Packed RAM pixels and an optional last-presented copy. A scroll is a
/// RAM memmove, not a read of the uncached PCI framebuffer. Presentation
/// compares RAM pixels, so even a full scroll touches only changed pixels.
struct Shadow {
    pixels:Vec<u32>,
    displayed:Vec<u32>,
    valid:bool,
    dirty:Option<DirtyRect>,
}
impl Shadow {
    fn new(width:usize,height:usize)->Option<Self>{
        let count=width.checked_mul(height)?;
        if count==0 || count>MAX_SHADOW_PIXELS {return None;}
        let mut pixels=Vec::new();
        pixels.try_reserve_exact(count).ok()?;
        pixels.resize(count,0);
        let mut displayed=Vec::new();
        if displayed.try_reserve_exact(count).is_ok(){displayed.resize(count,0);}
        Some(Self{pixels,displayed,valid:false,dirty:None})
    }
    fn mark(&mut self,rect:DirtyRect){
        self.dirty=Some(self.dirty.map_or(rect,|old|old.union(rect)));
    }
}

// Limine currently exposes only 32-bit modes. Use one aligned volatile
// store per pixel; unusual unaligned pitches/bases retain byte accesses.
unsafe fn write_mmio_pixel(base:*mut u8,offset:usize,word:u32) {
    let dst=base.add(offset);
    if dst as usize&3==0 { dst.cast::<u32>().write_volatile(word.to_le()); }
    else { for (i,b) in word.to_le_bytes().into_iter().enumerate(){dst.add(i).write_volatile(b);} }
}
unsafe fn read_mmio_pixel(base:*mut u8,offset:usize)->u32 {
    let src=base.add(offset);
    if src as usize&3==0 { u32::from_le(src.cast::<u32>().read_volatile()) }
    else { u32::from_le_bytes(core::array::from_fn(|i|src.add(i).read_volatile())) }
}

struct FramebufferConsole {
    base: *mut u8,
    mode: FramebufferMode,
    cursor_column: usize,
    cursor_row: usize,
    foreground: (u8, u8, u8),
    background: (u8, u8, u8),
    shadow:Option<Shadow>,
    batch_depth:u32,
    graphics_owner:u64,
}

// The framebuffer console is protected by `CONSOLE`; its raw pointer refers to
// bootloader-provided MMIO memory that is valid after x86_64 paging setup maps
// the Limine framebuffer virtual address.
unsafe impl Send for FramebufferConsole {}

impl FramebufferConsole {
    fn new(info: FramebufferInfo) -> Result<Self, FramebufferConsoleError> {
        let boot_framebuffer = boot_framebuffer_from_info(info)?;
        let base = boot_framebuffer.physical_address as *mut u8;
        if base.is_null() {
            return Err(FramebufferConsoleError::AddressUnavailable);
        }

        let mode = boot_framebuffer
            .mode()
            .map_err(FramebufferConsoleError::InvalidMode)?;

        Ok(Self {
            base,
            mode,
            cursor_column: 0,
            cursor_row: 0,
            foreground: DEFAULT_FOREGROUND,
            background: DEFAULT_BACKGROUND,
            shadow:Shadow::new(mode.width(),mode.height()),
            batch_depth:0,
            graphics_owner:0,
        })
    }

    fn clear(&mut self, color: (u8, u8, u8)) {
        self.fill_rect(0,0,self.mode.width(),self.mode.height(),color);
        self.cursor_column = 0;
        self.cursor_row = 0;
    }

    fn present(&mut self) {
        // Failure/debug/terminal ownership takes priority over a pending
        // milestone batch, even if the old owner was interrupted.
        if self.batch_depth!=0 && milestone_ui_active(){return;}
        if self.graphics_owner!=0 && matches!(render_mode(),BootRenderMode::Terminal|BootRenderMode::FramebufferConsole){
            // Keep accumulating console text in RAM; do not paint it over a
            // foreground game. The lease release repaints once.
            return;
        }
        let Some(shadow)=self.shadow.as_mut() else{return;};
        let Some(rect)=shadow.dirty.take() else{return;};
        let width=self.mode.width();
        let pitch=self.mode.pitch();
        let differential=!shadow.displayed.is_empty();
        for y in rect.y0..rect.y1 {
            let row=y*width;
            for x in rect.x0..rect.x1 {
                let i=row+x;
                let word=shadow.pixels[i];
                if !differential || !shadow.valid || shadow.displayed[i]!=word {
                    unsafe{write_mmio_pixel(self.base,y*pitch+x*4,word);}
                    if differential {shadow.displayed[i]=word;}
                }
            }
        }
        shadow.valid=true;
    }

    fn write_byte(&mut self, byte: u8) {
        match byte {
            b'\n' => self.newline(),
            b'\r' => self.cursor_column = 0,
            b'\t' => {
                let spaces = TAB_WIDTH - (self.cursor_column % TAB_WIDTH);
                for _ in 0..spaces {
                    self.write_printable_byte(b' ');
                }
            }
            _ => self.write_printable_byte(byte),
        }
    }

    fn write_printable_byte(&mut self, byte: u8) {
        if self.cursor_column >= self.columns() {
            self.newline();
        }

        let x = self.cursor_column * self.cell_width();
        let y = self.cursor_row * self.cell_height();
        self.draw_glyph(x, y, byte);
        self.advance_cursor();
    }

    fn encode(&self,color:(u8,u8,u8))->u32 {
        let (red,green,blue)=color;
        match self.mode.pixel_format() {
            PixelFormat::Rgb=>u32::from_le_bytes(encode_rgb(4,red,green,blue)),
            PixelFormat::Bgr=>u32::from_le_bytes(encode_bgr(4,red,green,blue)),
            PixelFormat::Xrgb=>u32::from_le_bytes([0,red,green,blue]),
            PixelFormat::Masks(masks)=>encode_masked(masks,red,green,blue),
        }
    }

    // Draw foreground and background together: exactly one pixel decision,
    // no clear-then-redraw of the same glyph, and encode colors only once.
    fn draw_glyph(&mut self, x: usize, y: usize, byte: u8) {
        let glyph=glyph_rows(byte);
        let width=self.mode.width();
        let height=self.mode.height();
        let x1=x.saturating_add(CELL_WIDTH).min(width);
        let y1=y.saturating_add(CELL_HEIGHT).min(height);
        if x>=x1 || y>=y1 {return;}
        let fg=self.encode(self.foreground);
        let bg=self.encode(self.background);
        let pitch=self.mode.pitch();
        if let Some(shadow)=self.shadow.as_mut() {
            let mut changed=false;
            for yy in y..y1 {
                for xx in x..x1 {
                    let word=if glyph[yy-y]&(0x80>>(xx-x))!=0 {fg}else{bg};
                    let pixel=&mut shadow.pixels[yy*width+xx];
                    changed|=*pixel!=word;
                    *pixel=word;
                }
            }
            if changed || !shadow.valid {shadow.mark(DirtyRect{x0:x,y0:y,x1,y1});}
        } else {
            for yy in y..y1 {
                for xx in x..x1 {
                    let word=if glyph[yy-y]&(0x80>>(xx-x))!=0 {fg}else{bg};
                    unsafe{write_mmio_pixel(self.base,yy*pitch+xx*4,word);}
                }
            }
        }
    }

    fn fill_rect(&mut self, x: usize, y: usize, width: usize, height: usize, color: (u8, u8, u8)) {
        let stride=self.mode.width();
        let x1=x.saturating_add(width).min(stride);
        let y1=y.saturating_add(height).min(self.mode.height());
        if x>=x1 || y>=y1 {return;}
        let word=self.encode(color);
        if let Some(shadow)=self.shadow.as_mut(){
            for yy in y..y1 {shadow.pixels[yy*stride+x..yy*stride+x1].fill(word);}
            shadow.mark(DirtyRect{x0:x,y0:y,x1,y1});
        } else {
            let pitch=self.mode.pitch();
            for yy in y..y1 {
                for xx in x..x1 {unsafe{write_mmio_pixel(self.base,yy*pitch+xx*4,word);}}
            }
        }
    }

    fn put_pixel(&mut self, x: usize, y: usize, color: (u8, u8, u8)) {
        self.fill_rect(x,y,1,1,color);
    }

    fn advance_cursor(&mut self) {
        self.cursor_column += 1;
        // Defer terminal wrapping until the next printable byte. A newline
        // immediately after a full-width line must not advance twice.
        if render_mode() != BootRenderMode::Terminal && self.cursor_column >= self.columns() {
            self.newline();
        }
    }

    fn newline(&mut self) {
        self.cursor_column = 0;
        self.cursor_row += 1;
        if self.cursor_row >= self.rows() {
            self.scroll();
            self.cursor_row = self.rows().saturating_sub(1);
        }
    }

    fn scroll(&mut self) {
        let height = self.mode.height();
        let cell_height = self.cell_height();
        if height <= cell_height {
            self.clear(self.background);
            return;
        }

        let width=self.mode.width();
        let pitch=self.mode.pitch();
        let background=self.encode(self.background);
        if let Some(shadow)=self.shadow.as_mut(){
            let skip=cell_height*width;
            let len=width*height;
            shadow.pixels.copy_within(skip..len,0);
            shadow.pixels[len-skip..].fill(background);
            shadow.mark(DirtyRect{x0:0,y0:0,x1:width,y1:height});
        } else {
            // Allocation-free fallback: use aligned 32-bit access and
            // preserve any pitch padding. Only this path reads VRAM.
            for y in 0..height-cell_height {
                for x in 0..width {
                    let word=unsafe{read_mmio_pixel(self.base,(y+cell_height)*pitch+x*4)};
                    unsafe{write_mmio_pixel(self.base,y*pitch+x*4,word);}
                }
            }
            self.fill_rect(0,height-cell_height,width,cell_height,self.background);
        }
    }

    fn scale(&self) -> usize {
        // Native 8x8 glyphs keep the interactive console compact.
        // The geometry reported to userspace uses the same cell dimensions.
        1
    }
    fn cell_width(&self) -> usize { CELL_WIDTH * self.scale() }
    fn cell_height(&self) -> usize { CELL_HEIGHT * self.scale() }
    fn columns(&self) -> usize { (self.mode.width() / self.cell_width()).max(1) }
    fn rows(&self) -> usize { (self.mode.height() / self.cell_height()).max(1) }
}

impl Write for FramebufferConsole {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            self.write_byte(byte);
        }
        Ok(())
    }
}

// A compact built-in 8x8 bitmap font for early boot diagnostics. Rows are
// encoded most-significant-bit first so bit 7 is the leftmost pixel. Mirage's
// early console keeps this data local in Rust instead of depending on C font
// blobs, headers, heap-backed font loading, or display-service policy.
const GLYPH_SPACE: [u8; CELL_HEIGHT] = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
const GLYPH_UNKNOWN: [u8; CELL_HEIGHT] = [0x3c, 0x42, 0x02, 0x0c, 0x10, 0x00, 0x10, 0x00];

fn glyph_rows(byte: u8) -> &'static [u8; CELL_HEIGHT] {
    match byte {
        b' ' => &GLYPH_SPACE,
        b'!' => &[0x18, 0x18, 0x18, 0x18, 0x18, 0x00, 0x18, 0x00],
        b'"' => &[0x66, 0x66, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00],
        b'#' => &[0x24, 0x7e, 0x24, 0x24, 0x7e, 0x24, 0x00, 0x00],
        b'$' => &[0x18, 0x3e, 0x58, 0x3c, 0x1a, 0x7c, 0x18, 0x00],
        b'%' => &[0x62, 0x66, 0x0c, 0x18, 0x30, 0x66, 0x46, 0x00],
        b'&' => &[0x30, 0x48, 0x50, 0x20, 0x54, 0x48, 0x34, 0x00],
        b'\'' => &[0x18, 0x18, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00],
        b'(' => &[0x0c, 0x18, 0x30, 0x30, 0x30, 0x18, 0x0c, 0x00],
        b')' => &[0x30, 0x18, 0x0c, 0x0c, 0x0c, 0x18, 0x30, 0x00],
        b'*' => &[0x00, 0x24, 0x18, 0x7e, 0x18, 0x24, 0x00, 0x00],
        b'+' => &[0x00, 0x18, 0x18, 0x7e, 0x18, 0x18, 0x00, 0x00],
        b',' => &[0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x10, 0x20],
        b'-' => &[0x00, 0x00, 0x00, 0x7e, 0x00, 0x00, 0x00, 0x00],
        b'.' => &[0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00],
        b'/' => &[0x02, 0x06, 0x0c, 0x18, 0x30, 0x60, 0x40, 0x00],
        b'0' => &[0x3c, 0x66, 0x6e, 0x76, 0x66, 0x66, 0x3c, 0x00],
        b'1' => &[0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7e, 0x00],
        b'2' => &[0x3c, 0x66, 0x06, 0x1c, 0x30, 0x66, 0x7e, 0x00],
        b'3' => &[0x3c, 0x66, 0x06, 0x1c, 0x06, 0x66, 0x3c, 0x00],
        b'4' => &[0x0c, 0x1c, 0x3c, 0x6c, 0x7e, 0x0c, 0x0c, 0x00],
        b'5' => &[0x7e, 0x60, 0x7c, 0x06, 0x06, 0x66, 0x3c, 0x00],
        b'6' => &[0x1c, 0x30, 0x60, 0x7c, 0x66, 0x66, 0x3c, 0x00],
        b'7' => &[0x7e, 0x66, 0x0c, 0x18, 0x18, 0x18, 0x18, 0x00],
        b'8' => &[0x3c, 0x66, 0x66, 0x3c, 0x66, 0x66, 0x3c, 0x00],
        b'9' => &[0x3c, 0x66, 0x66, 0x3e, 0x06, 0x0c, 0x38, 0x00],
        b':' => &[0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x00, 0x00],
        b';' => &[0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x10, 0x20],
        b'<' => &[0x0c, 0x18, 0x30, 0x60, 0x30, 0x18, 0x0c, 0x00],
        b'=' => &[0x00, 0x00, 0x7e, 0x00, 0x7e, 0x00, 0x00, 0x00],
        b'>' => &[0x30, 0x18, 0x0c, 0x06, 0x0c, 0x18, 0x30, 0x00],
        b'?' => &GLYPH_UNKNOWN,
        b'@' => &[0x3c, 0x42, 0x5a, 0x56, 0x5e, 0x40, 0x3c, 0x00],
        b'A' => &[0x18, 0x3c, 0x66, 0x66, 0x7e, 0x66, 0x66, 0x00],
        b'a' => &[0x00, 0x00, 0x3c, 0x06, 0x3e, 0x66, 0x3e, 0x00],
        b'B' => &[0x7c, 0x66, 0x66, 0x7c, 0x66, 0x66, 0x7c, 0x00],
        b'b' => &[0x60, 0x60, 0x7c, 0x66, 0x66, 0x66, 0x7c, 0x00],
        b'C' => &[0x3c, 0x66, 0x60, 0x60, 0x60, 0x66, 0x3c, 0x00],
        b'c' => &[0x00, 0x00, 0x3c, 0x66, 0x60, 0x66, 0x3c, 0x00],
        b'D' => &[0x78, 0x6c, 0x66, 0x66, 0x66, 0x6c, 0x78, 0x00],
        b'd' => &[0x06, 0x06, 0x3e, 0x66, 0x66, 0x66, 0x3e, 0x00],
        b'E' => &[0x7e, 0x60, 0x60, 0x7c, 0x60, 0x60, 0x7e, 0x00],
        b'e' => &[0x00, 0x00, 0x3c, 0x66, 0x7e, 0x60, 0x3c, 0x00],
        b'F' => &[0x7e, 0x60, 0x60, 0x7c, 0x60, 0x60, 0x60, 0x00],
        b'f' => &[0x1c, 0x36, 0x30, 0x7c, 0x30, 0x30, 0x30, 0x00],
        b'G' => &[0x3c, 0x66, 0x60, 0x6e, 0x66, 0x66, 0x3c, 0x00],
        b'g' => &[0x00, 0x00, 0x3e, 0x66, 0x66, 0x3e, 0x06, 0x3c],
        b'H' => &[0x66, 0x66, 0x66, 0x7e, 0x66, 0x66, 0x66, 0x00],
        b'h' => &[0x60, 0x60, 0x7c, 0x66, 0x66, 0x66, 0x66, 0x00],
        b'I' => &[0x3c, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3c, 0x00],
        b'i' => &[0x18, 0x00, 0x38, 0x18, 0x18, 0x18, 0x3c, 0x00],
        b'J' => &[0x1e, 0x0c, 0x0c, 0x0c, 0x6c, 0x6c, 0x38, 0x00],
        b'j' => &[0x0c, 0x00, 0x1c, 0x0c, 0x0c, 0x0c, 0x6c, 0x38],
        b'K' => &[0x66, 0x6c, 0x78, 0x70, 0x78, 0x6c, 0x66, 0x00],
        b'k' => &[0x60, 0x60, 0x66, 0x6c, 0x78, 0x6c, 0x66, 0x00],
        b'L' => &[0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7e, 0x00],
        b'l' => &[0x38, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3c, 0x00],
        b'M' => &[0x63, 0x77, 0x7f, 0x6b, 0x63, 0x63, 0x63, 0x00],
        b'm' => &[0x00, 0x00, 0x66, 0x7f, 0x6b, 0x63, 0x63, 0x00],
        b'N' => &[0x66, 0x76, 0x7e, 0x7e, 0x6e, 0x66, 0x66, 0x00],
        b'n' => &[0x00, 0x00, 0x7c, 0x66, 0x66, 0x66, 0x66, 0x00],
        b'O' => &[0x3c, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3c, 0x00],
        b'o' => &[0x00, 0x00, 0x3c, 0x66, 0x66, 0x66, 0x3c, 0x00],
        b'P' => &[0x7c, 0x66, 0x66, 0x7c, 0x60, 0x60, 0x60, 0x00],
        b'p' => &[0x00, 0x00, 0x7c, 0x66, 0x66, 0x7c, 0x60, 0x60],
        b'Q' => &[0x3c, 0x66, 0x66, 0x66, 0x6a, 0x6c, 0x36, 0x00],
        b'q' => &[0x00, 0x00, 0x3e, 0x66, 0x66, 0x3e, 0x06, 0x06],
        b'R' => &[0x7c, 0x66, 0x66, 0x7c, 0x78, 0x6c, 0x66, 0x00],
        b'r' => &[0x00, 0x00, 0x6c, 0x76, 0x60, 0x60, 0x60, 0x00],
        b'S' => &[0x3c, 0x66, 0x60, 0x3c, 0x06, 0x66, 0x3c, 0x00],
        b's' => &[0x00, 0x00, 0x3e, 0x60, 0x3c, 0x06, 0x7c, 0x00],
        b'T' => &[0x7e, 0x5a, 0x18, 0x18, 0x18, 0x18, 0x3c, 0x00],
        b't' => &[0x30, 0x30, 0x7c, 0x30, 0x30, 0x36, 0x1c, 0x00],
        b'U' => &[0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3c, 0x00],
        b'u' => &[0x00, 0x00, 0x66, 0x66, 0x66, 0x66, 0x3e, 0x00],
        b'V' => &[0x66, 0x66, 0x66, 0x66, 0x66, 0x3c, 0x18, 0x00],
        b'v' => &[0x00, 0x00, 0x66, 0x66, 0x66, 0x3c, 0x18, 0x00],
        b'W' => &[0x63, 0x63, 0x63, 0x6b, 0x7f, 0x77, 0x63, 0x00],
        b'w' => &[0x00, 0x00, 0x63, 0x63, 0x6b, 0x7f, 0x36, 0x00],
        b'X' => &[0x66, 0x66, 0x3c, 0x18, 0x3c, 0x66, 0x66, 0x00],
        b'x' => &[0x00, 0x00, 0x66, 0x3c, 0x18, 0x3c, 0x66, 0x00],
        b'Y' => &[0x66, 0x66, 0x66, 0x3c, 0x18, 0x18, 0x3c, 0x00],
        b'y' => &[0x00, 0x00, 0x66, 0x66, 0x66, 0x3e, 0x06, 0x3c],
        b'Z' => &[0x7e, 0x06, 0x0c, 0x18, 0x30, 0x60, 0x7e, 0x00],
        b'z' => &[0x00, 0x00, 0x7e, 0x0c, 0x18, 0x30, 0x7e, 0x00],
        b'[' => &[0x3c, 0x30, 0x30, 0x30, 0x30, 0x30, 0x3c, 0x00],
        b'\\' => &[0x40, 0x60, 0x30, 0x18, 0x0c, 0x06, 0x02, 0x00],
        b']' => &[0x3c, 0x0c, 0x0c, 0x0c, 0x0c, 0x0c, 0x3c, 0x00],
        b'^' => &[0x18, 0x3c, 0x66, 0x00, 0x00, 0x00, 0x00, 0x00],
        b'_' => &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7e, 0x00],
        b'`' => &[0x30, 0x18, 0x0c, 0x00, 0x00, 0x00, 0x00, 0x00],
        b'{' => &[0x0e, 0x18, 0x18, 0x70, 0x18, 0x18, 0x0e, 0x00],
        b'|' => &[0x18, 0x18, 0x18, 0x00, 0x18, 0x18, 0x18, 0x00],
        b'}' => &[0x70, 0x18, 0x18, 0x0e, 0x18, 0x18, 0x70, 0x00],
        b'~' => &[0x00, 0x00, 0x32, 0x4c, 0x00, 0x00, 0x00, 0x00],
        _ => &GLYPH_UNKNOWN,
    }
}

/// Convert typed x86_64 boot framebuffer metadata into the shared Mirage
/// framebuffer descriptor used by the first hardware framebuffer writer.
pub fn boot_framebuffer_from_info(
    info: FramebufferInfo,
) -> Result<BootFramebuffer, FramebufferConsoleError> {
    if info.bits_per_pixel != 32 {
        return Err(FramebufferConsoleError::InvalidMode(
            mirage_fb::FramebufferError::InvalidBitsPerPixel,
        ));
    }

    let width =
        usize::try_from(info.width).map_err(|_| FramebufferConsoleError::DimensionOverflow)?;
    let height =
        usize::try_from(info.height).map_err(|_| FramebufferConsoleError::DimensionOverflow)?;
    let pitch =
        usize::try_from(info.pitch).map_err(|_| FramebufferConsoleError::DimensionOverflow)?;
    let red_mask = checked_mask(info.red_mask_size, info.red_mask_shift)?;
    let green_mask = checked_mask(info.green_mask_size, info.green_mask_shift)?;
    let blue_mask = checked_mask(info.blue_mask_size, info.blue_mask_shift)?;
    let reserved_mask = reserved_mask(red_mask, green_mask, blue_mask, info.bits_per_pixel)?;
    let pixel_format = PixelFormat::Masks(PixelMasks::new(
        red_mask,
        green_mask,
        blue_mask,
        reserved_mask,
    ));

    Ok(BootFramebuffer {
        physical_address: info.address.0,
        width,
        height,
        pitch,
        bits_per_pixel: usize::from(info.bits_per_pixel),
        pixel_format,
        red_mask,
        green_mask,
        blue_mask,
        reserved_mask,
    })
}

fn checked_mask(size: u8, shift: u8) -> Result<u32, FramebufferConsoleError> {
    if size == 0 {
        return Ok(0);
    }

    if u16::from(size) + u16::from(shift) > u32::BITS as u16 {
        return Err(FramebufferConsoleError::InvalidMask);
    }

    let width_mask = 1u32
        .checked_shl(u32::from(size))
        .and_then(|value| value.checked_sub(1))
        .ok_or(FramebufferConsoleError::InvalidMask)?;
    width_mask
        .checked_shl(u32::from(shift))
        .ok_or(FramebufferConsoleError::InvalidMask)
}

fn reserved_mask(
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
    bits_per_pixel: u16,
) -> Result<u32, FramebufferConsoleError> {
    let active_bits = if bits_per_pixel == u32::BITS as u16 {
        u32::MAX
    } else {
        1u32.checked_shl(u32::from(bits_per_pixel))
            .and_then(|value| value.checked_sub(1))
            .ok_or(FramebufferConsoleError::InvalidMask)?
    };
    Ok(active_bits & !(red_mask | green_mask | blue_mask))
}

fn encode_rgb(bytes_per_pixel: usize, red: u8, green: u8, blue: u8) -> [u8; 4] {
    let mut bytes = [red, green, blue, 0];
    if bytes_per_pixel < 4 {
        bytes[3] = 0;
    }
    bytes
}

fn encode_bgr(bytes_per_pixel: usize, red: u8, green: u8, blue: u8) -> [u8; 4] {
    let mut bytes = [blue, green, red, 0];
    if bytes_per_pixel < 4 {
        bytes[3] = 0;
    }
    bytes
}

fn encode_masked(masks: PixelMasks, red: u8, green: u8, blue: u8) -> u32 {
    encode_channel(masks.red, red)
        | encode_channel(masks.green, green)
        | encode_channel(masks.blue, blue)
}

fn encode_channel(mask: u32, value: u8) -> u32 {
    if mask == 0 {
        return 0;
    }

    let shift = mask.trailing_zeros();
    let width = mask.count_ones();
    let max = if width >= u32::BITS {
        u32::MAX
    } else {
        (1u32 << width) - 1
    };
    let scaled = (u32::from(value) * max + 127) / 255;
    (scaled << shift) & mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::x86_64::boot::VirtualAddress;

    fn framebuffer_info() -> FramebufferInfo {
        FramebufferInfo {
            address: VirtualAddress(0x1_0000_0000),
            width: 1024,
            height: 768,
            pitch: 4096,
            bits_per_pixel: 32,
            red_mask_size: 8,
            red_mask_shift: 16,
            green_mask_size: 8,
            green_mask_shift: 8,
            blue_mask_size: 8,
            blue_mask_shift: 0,
        }
    }

    #[test]
    fn foreground_overlay_restores_terminal_shadow_and_pitch() {
        let mut pixels=[0xa5a5a5a5u32;20*16];
        let mut info=framebuffer_info();
        info.width=16;info.height=16;info.pitch=80;
        info.address=VirtualAddress(pixels.as_mut_ptr() as u64);
        let mut c=FramebufferConsole::new(info).unwrap();
        c.clear(DEFAULT_BACKGROUND);
        c.draw_glyph(0,8,b'A');
        c.present();
        let terminal=pixels;
        assert!(graphics_overlay(&mut c,0,8,2,1,&[0,0,255,0,0,255,0,0]));
        assert_ne!(pixels[8*20],terminal[8*20]);
        assert_eq!(c.shadow.as_ref().unwrap().pixels[8*16],terminal[8*20]);
        assert!(!graphics_overlay(&mut c,15,8,2,1,&[0;8]));
        restore_graphics_pixels(&mut c);
        assert_eq!(pixels,terminal);
    }

    #[test]
    fn shadow_batches_glyphs_and_scrolls_without_reading_framebuffer() {
        // Deliberately padded pitch. The renderer must never touch padding.
        let mut pixels=[0xa5a5a5a5u32;20*16];
        let mut info=framebuffer_info();
        info.width=16;info.height=16;info.pitch=80;
        info.address=VirtualAddress(pixels.as_mut_ptr() as u64);
        let mut c=FramebufferConsole::new(info).unwrap();
        assert!(c.shadow.is_some());
        c.clear(DEFAULT_BACKGROUND);
        c.draw_glyph(0,8,b'A');
        assert_eq!(pixels[0],0xa5a5a5a5);
        c.present();
        let lower=pixels[8*20..16*20].to_vec();
        // Poison VRAM before a scroll: the source must be the RAM shadow.
        pixels[8*20..16*20].fill(0xdeadbeef);
        // Invalidate last-presented data because this test deliberately
        // simulates an external writer; normal ownership has no such writer.
        c.shadow.as_mut().unwrap().valid=false;
        c.scroll();
        c.present();
        for y in 0..8{
            assert_eq!(&pixels[y*20..y*20+16],&lower[y*20..y*20+16]);
            assert_eq!(&pixels[(y+8)*20..(y+8)*20+16],&[0u32;16]);
        }
        assert_eq!(&pixels[16..20],&[0xa5a5a5a5;4]);
    }

    #[test]
    fn graphics_tile_preserves_pitch_and_bounds(){
        let mut pixels=[0xa5a5a5a5u32;6*4];
        let mut info=framebuffer_info();
        info.width=4;info.height=4;info.pitch=24;
        info.address=VirtualAddress(pixels.as_mut_ptr() as u64);
        let mut c=FramebufferConsole::new(info).unwrap();
        c.clear(DEFAULT_BACKGROUND);c.present();
        let data=[0x11,0x22,0x33,0xff, 0x44,0x55,0x66,0x99];
        assert!(blit_graphics_tile(&mut c,1,2,2,1,&data));
        assert_eq!(pixels[13],c.encode((0x33,0x22,0x11)));
        assert_eq!(pixels[14],c.encode((0x66,0x55,0x44)));
        assert_eq!(&pixels[16..18],&[0xa5a5a5a5;2]);
        assert_eq!(pixels[12],c.encode(DEFAULT_BACKGROUND));
        let before=pixels;
        assert!(!blit_graphics_tile(&mut c,3,2,2,1,&data));
        assert!(!blit_graphics_tile(&mut c,1,2,2,1,&data[..4]));
        assert_eq!(pixels,before);
        // Terminal overwrite after presentation uses the same shadow.
        c.fill_rect(1,2,1,1,DEFAULT_BACKGROUND);c.present();
        assert_eq!(pixels[13],c.encode(DEFAULT_BACKGROUND));
        // Exercise allocation-free scanout fallback too.
        c.shadow=None;
        assert!(blit_graphics_tile(&mut c,1,2,2,1,&data));
        assert_eq!(pixels[14],c.encode((0x66,0x55,0x44)));
    }

    #[test]
    fn repeated_glyph_skips_dirty_pixels() {
        let mut pixels=[0u32;8*8];
        let mut info=framebuffer_info();
        info.width=8;info.height=8;info.pitch=32;
        info.address=VirtualAddress(pixels.as_mut_ptr() as u64);
        let mut c=FramebufferConsole::new(info).unwrap();
        c.clear(DEFAULT_BACKGROUND);c.draw_glyph(0,0,b'A');c.present();
        c.draw_glyph(0,0,b'A');
        assert!(c.shadow.as_ref().unwrap().dirty.is_none());
        c.draw_glyph(0,0,b'B');
        assert!(c.shadow.as_ref().unwrap().dirty.is_some());
    }

    #[test]
    fn conversion_preserves_64_bit_address_and_masks() {
        let framebuffer = boot_framebuffer_from_info(framebuffer_info()).unwrap();

        assert_eq!(framebuffer.physical_address, 0x1_0000_0000);
        assert_eq!(framebuffer.red_mask, 0x00ff_0000);
        assert_eq!(framebuffer.green_mask, 0x0000_ff00);
        assert_eq!(framebuffer.blue_mask, 0x0000_00ff);
        assert_eq!(framebuffer.reserved_mask, 0xff00_0000);
        assert_eq!(
            framebuffer.pixel_format,
            PixelFormat::Masks(PixelMasks::new(
                0x00ff_0000,
                0x0000_ff00,
                0x0000_00ff,
                0xff00_0000,
            ))
        );
    }

    #[test]
    fn conversion_rejects_non_32_bpp_modes() {
        let mut info = framebuffer_info();
        info.bits_per_pixel = 24;

        assert!(matches!(
            boot_framebuffer_from_info(info),
            Err(FramebufferConsoleError::InvalidMode(
                mirage_fb::FramebufferError::InvalidBitsPerPixel
            ))
        ));
    }

    #[test]
    fn conversion_rejects_overflowing_masks() {
        let mut info = framebuffer_info();
        info.red_mask_size = 32;

        assert!(matches!(
            boot_framebuffer_from_info(info),
            Err(FramebufferConsoleError::InvalidMask)
        ));

        info.red_mask_size = 31;
        info.red_mask_shift = 2;

        assert!(matches!(
            boot_framebuffer_from_info(info),
            Err(FramebufferConsoleError::InvalidMask)
        ));
    }

    #[test]
    fn zero_sized_masks_are_empty() {
        let mut info = framebuffer_info();
        info.red_mask_size = 0;
        info.green_mask_size = 0;
        info.blue_mask_size = 0;

        let framebuffer = boot_framebuffer_from_info(info).unwrap();

        assert_eq!(framebuffer.red_mask, 0);
        assert_eq!(framebuffer.green_mask, 0);
        assert_eq!(framebuffer.blue_mask, 0);
        assert_eq!(framebuffer.reserved_mask, u32::MAX);
    }
}

#[cfg(test)]
#[test]
fn alphabet_has_distinct_case_glyphs() {
    for c in b'a'..=b'z' { assert_ne!(glyph_rows(c), glyph_rows(c.to_ascii_uppercase())); }
}
