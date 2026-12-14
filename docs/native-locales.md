# Native Mirage locale bring-up

The C library starts in C, as required by the C/POSIX startup contract.
Applications select the environment locale with setlocale(LC_ALL, "").
Supported names: C (POSIX alias), C.UTF-8 (UTF-8/UTF8 aliases), and
en_US.UTF-8 (en_US.utf8/en_US-utf8 aliases). Locale category overrides
follow LC_ALL, LC_<category>, LANG precedence. No host locale files are
read by the target.

Build and link checks:

    make -j6 gnu-sysroot-check
    make -j6 gnu-archive-tools

A disposable guest root can be built with GNU_FULL_PORTS="coreutils bash"
and GNU_ARCHIVE_TOOLS=1. To experiment with a multibyte GNU Bash build,
set MIRAGE_BASH_UTF8=1 in the build environment. Bash's existing
single-byte build remains the default until upstream multibyte integration
is validated.

Guest checks:

    locale -a
    locale --unicode-version
    locale-smoke
    export LANG=en_US.UTF-8
    locale charmap
    locale
    printf 'caf\303\251\n'

## Scope

* Restartable UTF-8 conversions use 1-4 bytes, reject overlong sequences,
  invalid continuation bytes, surrogates, and scalars above U+10FFFF.
  Implicit conversion state is per native libc thread.
* The C locale retains the SDK's historical byte-preserving conversion
  for 0x80-0xff, despite advertising the conventional C ASCII codeset.
  This is a compatibility extension, not strict ASCII conversion.
* Generated Unicode property/case/width data comes from build Python's
  unicodedata database, not host libc. For reproducible tables use the
  same Python Unicode database version; the version is queryable in
  the guest. Case conversion is single-codepoint and uses Python's
  single-codepoint mappings (not all Unicode simple mapping exceptions).
* C and C.UTF-8 use byte collation. en_US.UTF-8 has basic English
  numeric, monetary and time metadata and bootstrap Latin
  accent/case-insensitive primary collation with byte-order tie breaking.
  This is not the full Unicode Collation Algorithm or CLDR tailoring.
* Native TRE and fnmatch share the public wide character functions.
  The QFS filename ABI and terminal rendering are unchanged. Unicode
  normalization, grapheme-cluster width, bidirectional text, message
  catalogs, locale_t/newlocale/uselocale and localedef are not provided.
  setlocale remains process-wide and is not safe against concurrent
  locale changes.

The additions require native SDK and upstream program rebuilds. No new
kernel syscall is needed for this locale feature. Guest tests and
multibyte Bash integration must be validated on the target.
