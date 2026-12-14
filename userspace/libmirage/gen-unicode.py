"""Generate compact native Unicode tables from build Python's Unicode database.

No target execution, host locale, network access or host libc data is used.
The database version is recorded in the generated file. For reproducible
builds use the same Python Unicode database version.
"""
import argparse
from pathlib import Path
import unicodedata as u

def ranges(values):
    start = 0
    previous = None
    for cp, value in enumerate(values):
        if value != previous:
            if previous is not None and previous:
                yield start, cp - 1, previous
            start, previous = cp, value
    if previous:
        yield start, cp, previous

def flags(cp):
    c = chr(cp)
    cat = u.category(c)
    # POSIX digit/xdigit remain ASCII. Alphabetic includes letter numbers;
    # Python's derived case properties are used for lower/upper.
    alpha = c.isalpha() or cat == "Nl"
    digit = 48 <= cp <= 57
    blank = cat == "Zs" or cp == 9
    space = cat in ("Zs", "Zl", "Zp") or cp in (9, 10, 11, 12, 13, 0x85)
    control = cat == "Cc"
    printable = cat not in ("Cc", "Cs", "Cn", "Zl", "Zp") and (cat != "Cf" or cp in (0x200c, 0x200d))
    graph = printable and not space
    props = (alpha or digit, alpha, blank, control, digit, graph,
             c.islower(), printable, graph and not (alpha or digit),
             space, c.isupper(), digit or 65 <= cp <= 70 or 97 <= cp <= 102)
    mask = sum(1 << i for i, yes in enumerate(props) if yes)
    width = 0 if cp == 0 or cat in ("Mn", "Me", "Cf") else (
        3 if not printable else 2 if u.east_asian_width(c) in ("W", "F") else 1)
    return mask | (width << 12)

def case_pairs(method):
    for cp in range(0x110000):
        c = chr(cp)
        mapped = getattr(c, method)()
        # Unicode simple lowercase of capital dotted I is i; Python's
        # full lowercase expands it to i + combining dot.
        if method == "lower" and cp == 0x130:
            mapped = "i"
        if len(mapped) == 1 and mapped != c:
            yield cp, ord(mapped)

def collation_pairs():
    # Bootstrap English primary weights: canonical Latin accents and case
    # share the base letter. This is not the full Unicode Collation Algorithm.
    for cp in range(0x110000):
        ch = chr(cp)
        if u.category(ch) in ("Mn", "Me"):
            yield cp, 0
            continue
        d = u.normalize("NFD", ch)
        base = d[0].lower()
        if len(base) == 1 and "a" <= base <= "z" and all(
                u.category(c) in ("Mn", "Me") for c in d[1:]):
            if ord(base) != cp:
                yield cp, ord(base)

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    lines = ["/* Generated from Python Unicode " + u.unidata_version + "; do not edit. */",
             '#define MIRAGE_UNICODE_VERSION "' + u.unidata_version + '"',
             "static const struct unicode_range unicode_ranges[] = {"]
    lines.extend("    {0x%x,0x%x,0x%x}," % row for row in ranges(map(flags, range(0x110000))))
    lines.append("};")
    for method in ("lower", "upper"):
        lines.append("static const struct unicode_case unicode_" + method + "[] = {")
        lines.extend("    {0x%x,0x%x}," % row for row in case_pairs(method))
        lines.append("};")
    lines.append("static const struct unicode_case unicode_collation[] = {")
    lines.extend("    {0x%x,0x%x}," % row for row in collation_pairs())
    lines.append("};")
    data = "\n".join(lines) + "\n"
    args.output.parent.mkdir(parents=True, exist_ok=True)
    if not args.output.exists() or args.output.read_text() != data:
        tmp = args.output.with_suffix(".tmp")
        tmp.write_text(data)
        tmp.replace(args.output)

if __name__ == "__main__":
    main()
