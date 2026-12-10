"""Prepare the pinned Coreutils 8.32 uptime port in a private source copy.

The upstream command retains its GNU option handling and formatting. Only
the system-information backend and unavailable accounting fields change.
No Linux OS identity or host procfs/utmp data is used.
"""
import pathlib
import shutil


def replace_once(source, old, new):
    if source.count(old) != 1:
        raise ValueError("Coreutils 8.32 uptime source changed: " + repr(old))
    return source.replace(old, new, 1)


def splice(source, start, end, replacement):
    if source.count(start) != 1 or source.count(end) != 1:
        raise ValueError("Coreutils 8.32 uptime source anchors changed")
    first = source.index(start)
    last = source.index(end, first + len(start))
    return source[:first] + replacement + source[last:]


def adapt_uptime(source):
    source = replace_once(source, '#include "readutmp.h"', '#include <time.h>')
    source = replace_once(source, 'print_uptime (size_t n, const STRUCT_UTMP *this)',
                          'print_uptime (void)')
    source = splice(source, '  size_t entries = 0;', '  updays = uptime / 86400;', """  struct timespec elapsed;
  time_t time_now;
  time_t uptime;
  long int updays;
  int uphours;
  int upmins;
  struct tm *tmn;

  /* Mirage CLOCK_MONOTONIC is boot-relative and independent of RTC. */
  if (clock_gettime (CLOCK_MONOTONIC, &elapsed) != 0)
    die (EXIT_FAILURE, errno, _("couldn't get system uptime"));
  uptime = elapsed.tv_sec;
  time_now = time (NULL);
""")
    source = replace_once(source, 'tmn = localtime (&time_now);',
                          'tmn = time_now == (time_t) -1 ? NULL : localtime (&time_now);')
    source = splice(source, '  printf (ngettext ("%lu user"', '\nvoid\nusage (int status)',
                    '''  /* No session database or scheduler load averages are exported yet. */
  puts (_("user count unavailable; load average unavailable"));
}
''')
    source = splice(source, '      printf (_("Usage: %s [OPTION]... [FILE]', '      fputs (HELP_OPTION_DESCRIPTION, stdout);',
                    '''      printf (_("Usage: %s [OPTION]...\\n"), program_name);
      puts (_("Print the current time and elapsed system uptime."));
      puts (_("User counts and load averages are not available on Mirage."));
''')
    source = splice(source, '    case 0:', '    default:', '''    case 0:
      print_uptime ();
      break;

''')
    return source


def prepare_coreutils(pristine, private):
    pristine, private = pathlib.Path(pristine), pathlib.Path(private)
    patched = adapt_uptime((pristine / "src/uptime.c").read_text())
    if private.is_symlink():
        raise ValueError("refusing symlinked Coreutils private source")
    if not private.exists():
        # The parent port build is fingerprinted and reset when the SDK,
        # adapter or upstream source changes.
        shutil.copytree(pristine, private, symlinks=True)
    destination = private / "src/uptime.c"
    if destination.read_text() != patched:
        destination.write_text(patched)
    return private
