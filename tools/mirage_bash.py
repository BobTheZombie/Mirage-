"""Adapt pinned Bash 5.2 for Mirage's single-byte/no-job-control profile.

The parser guard follows the non-multibyte build fix by Vincent Fazio
(Buildroot commit 47a74ffa8137c22686e6196e0b1e74861d1bd81c).
Patch both the grammar and shipped parser so bison is not required.
Never alter the verified upstream extraction.
"""
import pathlib
import re
import shutil


def guard_alias_end(source):
    # The end-of-alias synthetic space is inherently single-byte.
    # Only a multibyte parser has a property array to update.
    start = re.compile(r"(?m)^([ \t]*)if \(shell_input_line_index == shell_input_line_len && last_shell_getc_is_singlebyte == 0\)[ \t]*$")
    matches = list(start.finditer(source))
    if len(matches) != 1:
        raise ValueError("Bash 5.2 alias-end parser anchor changed")
    m = matches[0]
    end = re.search(r"(?m)^[ \t]*return ' ';[ \t]*/\* END_ALIAS \*/", source[m.end():])
    if not end:
        raise ValueError("Bash 5.2 alias-end return anchor changed")
    finish = m.end() + end.start()
    block = source[m.start():finish]
    if "shell_input_line_property[shell_input_line_index - 1] = 1;" not in block:
        raise ValueError("Bash 5.2 multibyte property write missing")
    return (source[:m.start()] + "#if defined (HANDLE_MULTIBYTE)\n" +
            block + "#endif /* HANDLE_MULTIBYTE */\n" + source[finish:])


def declare_parser_nojobs_count(source):
    # The no-job-control parser never includes jobs.h. Declare the existing
    # backend function next to cleanup_dead_jobs, in both parser sources.
    anchor = re.compile(r"(?m)^(extern int cleanup_dead_jobs[^\n]*;[ \t]*)$")
    matches = list(anchor.finditer(source))
    if len(matches) != 1:
        raise ValueError("Bash 5.2 parser nojobs declaration anchor changed")
    return anchor.sub(r"\1\nextern int count_all_jobs (void);", source, count=1)


def declare_nojobs_count(header, implementation):
    # The shipped nojobs backend provides count_all_jobs even though
    # jobs.h declares it only inside JOB_CONTROL. Expose the real function.
    if not re.search(r"(?m)^count_all_jobs\s*\(", implementation):
        raise ValueError("Bash 5.2 nojobs count implementation missing")
    anchor = re.compile(r"(?m)^extern int count_all_jobs[^\n]*;[ \t]*$")
    matches = list(anchor.finditer(header))
    if len(matches) != 1:
        raise ValueError("Bash 5.2 jobs declaration anchor changed")
    # Add the prototype before the original header guard's final endif.
    endings = list(re.finditer(r"(?m)^#[ \t]*endif\b[^\n]*$", header))
    if not endings:
        raise ValueError("Bash 5.2 jobs header guard missing")
    pos = endings[-1].start()
    return header[:pos] + "#if !defined (JOB_CONTROL)\nextern int count_all_jobs (void);\n#endif\n" + header[pos:]


def adapt_input_avail(source):
    # Normalize only the two known signal-related guards. The release
    # tarball and later upstream revisions differ in spacing and whether
    # the declaration already covers select.
    guard = r"(?m)^#[ \t]*if[ \t]+([^\n]+)\n"
    canonical = "#if defined (HAVE_SELECT) || defined (HAVE_PSELECT)\n"
    for body in (r"#[ \t]*include[ \t]+<signal\.h>",
                 r"[ \t]*sigset_t[ \t]+set[ \t]*,[ \t]*oset[ \t]*;"):
        pattern = re.compile(guard + r"(?=" + body + r"[ \t]*$)")
        matches = list(pattern.finditer(source))
        if len(matches) != 1:
            raise ValueError("Bash 5.2 signal guard missing: " + body)
        m = matches[0]
        condition = re.sub(r"\s+", "", m.group(1))
        if condition not in ("defined(HAVE_PSELECT)", "defined(HAVE_SELECT)",
                             "defined(HAVE_SELECT)||defined(HAVE_PSELECT)",
                             "defined(HAVE_PSELECT)||defined(HAVE_SELECT)"):
            raise ValueError("Unexpected Bash input signal guard: " + m.group(1))
        source = source[:m.start()] + canonical + source[m.end():]
    restore = re.compile(r"sigprocmask\s*\(\s*SIG_(?:BLOCK|SETMASK)\s*,\s*&oset\s*,\s*\(sigset_t\s*\*\)\s*NULL\s*\)\s*;")
    source, count = restore.subn("sigprocmask (SIG_SETMASK, &oset, (sigset_t *)NULL);", source)
    if count != 1:
        raise ValueError("Bash 5.2 input mask restore anchor changed")
    return source


def adapt_netopen(source):
    # The upstream no-network branch calls these without their headers.
    old = "#else /* !HAVE_NETWORK */"
    if source.count(old) != 1:
        raise ValueError("Bash 5.2 no-network anchor changed")
    # Only internal_error and gettext are needed here. shell.h drags in
    # command structures requiring pid_t and unrelated shell declarations.
    return source.replace(old, old + '\n\n#include <bashintl.h>\n#include "error.h"', 1)


def adapt_tmpfile(source):
    # Never use the legacy name-only mktemp API. Real temporary files use
    # native mkstemp, while Bash retains its own name-generation fallback.
    old = "#include <config.h>"
    if source.count(old) != 1:
        raise ValueError("Bash 5.2 tmpfile config anchor changed")
    return source.replace(old, old + "\n#undef USE_MKTEMP", 1)


def adapt_libsh_makefile(source):
    # Bash 5.2 can retain a strtoimax replacement even after the native
    # function check succeeds. The port's mandatory SDK link probe proves
    # that the native symbol exists before configure generates this file.
    # Filter only this known duplicate; preserve every other replacement.
    pattern = re.compile(r"(?m)^([ \t]*LIBOBJS[ \t]*=[ \t]*)@LIBOBJS@[ \t]*$")
    result, count = pattern.subn(
        lambda m: m.group(1) + "$(filter-out strtoimax.o %/strtoimax.o,@LIBOBJS@)",
        source)
    if count != 1:
        raise ValueError("Bash 5.2 libsh LIBOBJS template anchor changed")
    return result


def prepare_bash(pristine, private):
    pristine, private = pathlib.Path(pristine), pathlib.Path(private)
    patches = {name: declare_parser_nojobs_count(guard_alias_end((pristine / name).read_text()))
               for name in ("parse.y", "y.tab.c")}
    patches["jobs.h"] = declare_nojobs_count(
        (pristine / "jobs.h").read_text(), (pristine / "nojobs.c").read_text())
    patches["lib/sh/input_avail.c"] = adapt_input_avail((pristine / "lib/sh/input_avail.c").read_text())
    patches["lib/sh/netopen.c"] = adapt_netopen((pristine / "lib/sh/netopen.c").read_text())
    patches["lib/sh/tmpfile.c"] = adapt_tmpfile((pristine / "lib/sh/tmpfile.c").read_text())
    patches["lib/sh/Makefile.in"] = adapt_libsh_makefile((pristine / "lib/sh/Makefile.in").read_text())
    if private.is_symlink():
        raise ValueError("refusing symlinked Bash private source")
    if not private.exists():
        shutil.copytree(pristine, private, symlinks=True)
    # Keep y.tab.c newer than parse.y on first preparation to avoid
    # rebuilding the generated parser with an unrelated host yacc.
    for name in ("parse.y", "jobs.h", "lib/sh/input_avail.c", "lib/sh/netopen.c", "lib/sh/tmpfile.c", "lib/sh/Makefile.in", "y.tab.c"):
        dest = private / name
        if dest.is_symlink():
            raise ValueError("refusing symlinked Bash parser file: " + name)
        if dest.read_text() != patches[name]:
            dest.write_text(patches[name])
    return private
