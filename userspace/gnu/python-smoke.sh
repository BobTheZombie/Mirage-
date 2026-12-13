#!/bin/sh
set -eu
export PYTHONHOME=/usr
python3 --version
python3 -c 'import sys, os, encodings, json; assert sys.platform == "mirage"; assert json.loads("{\"answer\":42}")["answer"] == 42; print("native Python: 42")'
echo "Mirage native Python core/stdlib PASS"
