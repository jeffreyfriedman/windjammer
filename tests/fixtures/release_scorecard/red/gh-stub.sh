#!/bin/sh
# gh stand-in for the release scorecard selftest: open bug issues only
case "$*" in *"--label bug --state open"*) ;; *) exit 2 ;; esac
echo '[{"number": 1}, {"number": 2}, {"number": 3}, {"number": 4}]'
