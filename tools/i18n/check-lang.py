#!/usr/bin/env python3
"""Check every lang/<code>.json against lang/en.json before a release. Read-only.

  python3 tools/i18n/check-lang.py

For each language: every English message is there, none is left over from
removed English, each was made from the current English (fingerprint), and each
passes the same check translate.py makes (placeholders, plural forms, select
choices, HTML tags). en-XA (the pseudo-language) must match en.json's messages
and fingerprints. Prints one line per problem; exit 1 if any.
"""
import glob, json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from icu import check_translation  # noqa: E402

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
en = json.load(open(os.path.join(ROOT, "lang", "en.json"), encoding="utf-8"))["messages"]
problems = 0


def bad(code, msg):
    global problems
    problems += 1
    print("%s: %s" % (code, msg))


for path in sorted(glob.glob(os.path.join(ROOT, "lang", "*.json"))):
    code = os.path.basename(path)[:-5]
    if code == "en":
        continue
    try:
        d = json.load(open(path, encoding="utf-8"))
    except ValueError as e:
        bad(code, "not valid JSON: %s" % e)
        continue
    if d.get("lang") != code:
        bad(code, "\"lang\" says %r" % d.get("lang"))
    msgs = d.get("messages", {})
    for k in sorted(set(en) - set(msgs)):
        bad(code, "missing %s" % k)
    for k in sorted(set(msgs) - set(en)):
        bad(code, "left over (no longer in English) %s" % k)
    for k in sorted(set(msgs) & set(en)):
        tr, fp = msgs[k][0], msgs[k][1] if len(msgs[k]) > 1 else None
        if fp != en[k][1]:
            bad(code, "%s was translated from older English" % k)
        if code == "en-XA":
            continue
        why = check_translation(tr, en[k][0], code)
        if why:
            bad(code, "%s: %s" % (k, why))

print("%d problem(s)" % problems if problems else "all languages match the English")
sys.exit(1 if problems else 0)
