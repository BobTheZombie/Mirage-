import pathlib
import sys
import unittest
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from mirage_bash import (guard_alias_end, declare_nojobs_count, declare_parser_nojobs_count,
                         adapt_input_avail, adapt_netopen, adapt_tmpfile, adapt_libsh_makefile)

class BashPortTests(unittest.TestCase):
    def test_guard_keeps_alias_return_unconditional(self):
        source = """      parser_state |= PST_ENDALIAS;
      if (shell_input_line_index == shell_input_line_len && last_shell_getc_is_singlebyte == 0)
        {
#if 0
          alternate();
#else
          shell_input_line_property[shell_input_line_index - 1] = 1;
#endif
        }
      return ' '; /* END_ALIAS */
"""
        result = guard_alias_end(source)
        self.assertIn("#if defined (HANDLE_MULTIBYTE)\n      if", result)
        self.assertIn("#endif /* HANDLE_MULTIBYTE */\n      return", result)
        with self.assertRaises(ValueError):
            guard_alias_end("unexpected source")

    def test_parser_nojobs_prototype(self):
        source = '#if defined (JOB_CONTROL)\n#  include "jobs.h"\n#else\nextern int cleanup_dead_jobs PARAMS((void));\n#endif /* JOB_CONTROL */\n'
        result = declare_parser_nojobs_count(source)
        self.assertIn("extern int cleanup_dead_jobs PARAMS((void));\nextern int count_all_jobs (void);\n#endif", result)
        with self.assertRaises(ValueError):
            declare_parser_nojobs_count("unexpected source")

    def test_select_only_signal_path(self):
        source = ("#if defined (HAVE_PSELECT)\n#  include <signal.h>\n#endif\n"
                  "#if defined (HAVE_PSELECT)\n  sigset_t set, oset;\n#endif\n"
                  "sigprocmask (SIG_BLOCK, &oset, (sigset_t *)NULL);")
        result = adapt_input_avail(source)
        self.assertEqual(result.count("defined (HAVE_SELECT) || defined (HAVE_PSELECT)"), 2)
        self.assertIn("sigprocmask (SIG_SETMASK, &oset", result)
        with self.assertRaises(ValueError):
            adapt_input_avail("unexpected source")

    def test_select_guard_variants(self):
        for condition in ("defined(HAVE_SELECT)",
                          "defined(HAVE_SELECT) || defined (HAVE_PSELECT)",
                          "defined (HAVE_PSELECT) || defined(HAVE_SELECT)"):
            with self.subTest(condition=condition):
                source = ("#if defined (HAVE_PSELECT)\n#  include <signal.h>\n#endif\n"
                          "#if " + condition + "\n\tsigset_t set, oset;\n#endif\n"
                          "sigprocmask (SIG_BLOCK, &oset, (sigset_t *)NULL);")
                result = adapt_input_avail(source)
                self.assertEqual(result.count("defined (HAVE_SELECT) || defined (HAVE_PSELECT)"), 2)
                self.assertEqual(adapt_input_avail(result), result)

    def test_native_strtoimax_excluded_from_replacements(self):
        source = "LIBOBJS = @LIBOBJS@\nOBJECTS = fixed.o ${LIBOBJS}\n"
        result = adapt_libsh_makefile(source)
        self.assertIn("LIBOBJS = $(filter-out strtoimax.o %/strtoimax.o,@LIBOBJS@)", result)
        self.assertIn("OBJECTS = fixed.o ${LIBOBJS}", result)
        with self.assertRaises(ValueError):
            adapt_libsh_makefile("unexpected source")

    def test_optional_backends(self):
        result = adapt_netopen("#else /* !HAVE_NETWORK */")
        self.assertIn("#include <bashintl.h>", result)
        self.assertIn('#include "error.h"', result)
        self.assertNotIn("shell.h", result)
        self.assertIn("#undef USE_MKTEMP", adapt_tmpfile("#include <config.h>"))

    def test_nojobs_prototype(self):
        header = "#ifndef JOBS_H\n#define JOBS_H\n#if defined(JOB_CONTROL)\nextern int count_all_jobs PARAMS((void));\n#endif\n#endif\n"
        result = declare_nojobs_count(header, "int\ncount_all_jobs ()\n{ return 0; }\n")
        self.assertIn("#if !defined (JOB_CONTROL)\nextern int count_all_jobs (void);\n#endif\n#endif", result)
        with self.assertRaises(ValueError):
            declare_nojobs_count(header, "missing")

if __name__ == "__main__":
    unittest.main()
