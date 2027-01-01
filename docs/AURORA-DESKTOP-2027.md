# Aurora desktop refresh

This branch builds on the Stage 7 AMD-Vi bring-up without changing the
kernel or its hardware admission policy. Aurora is still a native CPU/SSE2
compositor. The frosted material uses antialiased rounded geometry,
translucent tint and an edge highlight over a soft procedural wallpaper;
it is **not** live Gaussian backdrop blur, GPU acceleration or a new
graphics driver. Solid surfaces can be selected in Settings.

## What changed

- A redesigned floating dock, gradient app icons, softened original
  Glacier/Dusk/Forest wallpapers, translucent window chrome and app menu.
- Settings (top-bar sliders icon or Applications): Appearance, Sound &
  Power and About. Wallpaper, accent and glass controls apply immediately
  to all windows. Appearance preferences are saved to
  `/etc/aurora-desktop.conf` via exclusive temporary file, fsync and rename
  when the root filesystem supports it; save failures leave the session
  preference active and display a notice. No fabricated sound or CPU
  capability is exposed.
- Right-click the desktop for launch shortcuts and personalization; right-
  click a window title or running dock task for restore, minimize, maximize,
  or close. Right-click in Files for file operations. Esc or clicking
  outside a menu dismisses it. The Doom captured mouse and Wayland
  client input paths are preserved.
- Files: side navigation on larger windows, editable absolute location,
  back/forward and up, case-insensitive name filter, list/grid layouts,
  directories-first ordering, size/type metadata, pagination, keyboard
  selection, double-click/Enter to open folders or preview files. The
  context menu offers new folder, copy, cut/move, paste, rename, refresh,
  delete confirmation, item information and hidden-file visibility.
- Ctrl+L location, Ctrl+F filter, Ctrl+C copy, Ctrl+X cut, Ctrl+V paste,
  F2 rename, F5 refresh, Delete confirmation, arrows and Page Up/Down.
- File operations remain bounded: up to 256 stored entries per listing,
  2048 scanned records, 256-byte paths, 64 MiB regular-file copy with
  bounded chunks, no recursive delete/copy, no intentional overwrite.
  Cut/paste uses filesystem rename and cannot cross filesystems that
  reject rename. Preview is text or binary-file metadata, not an
  arbitrary application launcher. In very small windows some sidebar or
  settings controls require maximizing.

## Validation

Native desktop host regressions exercise window/input, right-click
dispatch, fonts/alpha/glass, preferences, directory history/filter,
copy/move/rename/delete, Wayland wire and the Doom peer transport.
Native desktop binaries build with Mirage libc and the static ELF
validation rules. A host render of the actual painter was inspected.
The branch does not claim fresh QEMU or physical-device boot acceptance;
test the USB image on a disposable target before treating it as stable.
