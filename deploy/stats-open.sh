#!/usr/bin/env bash
# From the workstation: refresh the visits report on the server, copy it here and open
# it in the browser. The report never leaves the server otherwise.
#   deploy/stats-open.sh ubuntu@<server-ip>   [SSH_KEY=~/.ssh/uto_aws_ed25519]
set -euo pipefail

HOST="${1:?usage: deploy/stats-open.sh user@host}"
KEY="${SSH_KEY:-$HOME/.ssh/uto_aws_ed25519}"
HERE="$(cd "$(dirname "$0")" && pwd)/stats"
mkdir -p "$HERE"

ssh -i "$KEY" "$HOST" 'cd uto && bash deploy/stats.sh'
scp -q -i "$KEY" "$HOST:uto/deploy/stats/report.html" "$HERE/report.html"
echo "$HERE/report.html"
xdg-open "$HERE/report.html" >/dev/null 2>&1 || open "$HERE/report.html" 2>/dev/null || true
