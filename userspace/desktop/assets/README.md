# Aurora font assets

The checked-in `../fonts.h` is a compact 4-bit alpha coverage atlas of printable
ASCII, rendered by Pillow 13.0.0 / FreeType from two SIL Open Font License 1.1
TrueType fonts. The native executable does not need Pillow, FreeType or a
font file at runtime. Glyph positions, advances, proportional UI widths,
baseline and monospaced console metrics come from the TrueType originals.

Input font provenance:
- Inter Regular (Inter Project Authors, https://github.com/rsms/inter).
  Font file SHA-256: a414b48aa577ef2c62ebb135341ddeef33ee26a4f5dc9f787f93c1aab08ebb50
- DM Mono Regular (DM Mono Project Authors, https://github.com/googlefonts/dm-mono).
  Font file SHA-256: f98ada968dc3b6b2c08d3f5caaf266977df0bfe0929372b93df5a06cf2ace450

License/copyright notices are in Inter.OFL.txt and DMMono.OFL.txt and are installed
together into the QFS root image. The atlas does not redistribute the source TTFs.
To regenerate with locally obtained licensed copies of the exact font files:

```sh
python3 assets/gen-fonts.py /path/to/Inter-Regular.ttf /path/to/DMMono-Regular.ttf > fonts.h
```

Run from userspace/desktop. The renderer supports 14/23/34-pixel UI styles and
13-pixel monospace, 4-bit antialiased coverage, and ASCII; it is not a general
runtime TrueType parser or text shaping engine. Wallpapers and application
icons are original procedural artwork; no external graphical assets are
required by the desktop.
