#!/bin/sh
# Syntax-check every web-app script the way browsers load it: files that use
# import/export are ES modules and are checked as such (node --check on a
# plain .js file does not catch every module syntax error). Needs node and
# python3 (the translation checks).
set -u
dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
bad=0
for f in static/js/*.js static/sw.js; do
  if grep -q -E '^(import|export) ' "$f"; then
    cp "$f" "$dir/$(basename "$f" .js).mjs"
    node --check "$dir/$(basename "$f" .js).mjs" || { echo "FAIL $f"; bad=1; }
  else
    node --check "$f" || { echo "FAIL $f"; bad=1; }
  fi
done
[ $bad = 0 ] && echo "all scripts parse"
# Translated text in an attribute must be quoted (an unquoted attribute lets a translation add attributes).
if grep -nE "[a-zA-Z-]+=' *\+ *(esc\()?t\(" static/js/*.js; then echo "FAIL: unquoted attribute with translated text (above)"; bad=1; fi
# Translations: lang/en.json is what the code says, and every language matches it
# (placeholders, plural forms, made from the current English). Needs python3.
python3 tools/i18n/build-en.py --check || { echo "FAIL: lang/en.json"; bad=1; }
python3 tools/i18n/check-lang.py > /dev/null || { python3 tools/i18n/check-lang.py | tail -20; echo "FAIL: translations"; bad=1; }
# Unit tests of the pure modules.
node scripts/test-camaddr.mjs || bad=1
node scripts/test-display.mjs || bad=1
node scripts/test-fit.mjs || bad=1
exit $bad
