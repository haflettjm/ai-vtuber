#!/bin/sh
set -eu
# exec keeps the application as the supervised process through its own exec-based restart.
exec /usr/local/bin/nova-listen --no-window "$@"
