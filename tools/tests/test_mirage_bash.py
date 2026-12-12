import pathlib
import sys
import unittest
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from mirage_bash import guard_alias_end, declare_nojobs_count, declare_parser_nojobs_count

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

    def test_nojobs_prototype(self):
        header = "#ifndef JOBS_H\n#define JOBS_H\n#if defined(JOB_CONTROL)\nextern int count_all_jobs PARAMS((void));\n#endif\n#endif\n"
        result = declare_nojobs_count(header, "int\ncount_all_jobs ()\n{ return 0; }\n")
        self.assertIn("#if !defined (JOB_CONTROL)\nextern int count_all_jobs (void);\n#endif\n#endif", result)
        with self.assertRaises(ValueError):
            declare_nojobs_count(header, "missing")

if __name__ == "__main__":
    unittest.main()
