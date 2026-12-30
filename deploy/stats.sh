#!/usr/bin/env bash
# Visits report: GoAccess over Caddy's access log (deploy/logs, one year kept), written
# to deploy/stats/report.html. Runs on the server (cron does it nightly):
#   bash deploy/stats.sh
# IPs are anonymized in the report and known robots left out. Optional, in deploy/.env:
#   STATS_EXCLUDE_IPS="1.2.3.4 5.6.7.8"   (e.g. the team's office, to count only others)
set -euo pipefail

cd "$(dirname "$0")/.."
if [ -f deploy/.env ]; then set -a; . deploy/.env; set +a; fi
LOGS="$PWD/deploy/logs"
OUT="$PWD/deploy/stats"
mkdir -p "$OUT"

EXCLUDE=()
for ip in ${STATS_EXCLUDE_IPS:-}; do EXCLUDE+=(--exclude-ip "$ip"); done

# The log files belong to Caddy (root); GoAccess reads them in its container. Rolled
# files (access-<date>.log.gz) first, oldest to newest, then the current one.
docker run --rm -i -e LANG=es_ES.UTF-8 -e TZ=America/Bogota \
    -v "$LOGS:/logs:ro" -v "$OUT:/out" --entrypoint sh allinurl/goaccess -c '
    set -e
    ls /logs/access*.log* >/dev/null 2>&1 || { echo "No access log yet."; exit 0; }
    for f in $(ls /logs/access-*.log.gz 2>/dev/null | sort) /logs/access.log; do
        [ -f "$f" ] || continue
        case "$f" in *.gz) zcat "$f" ;; *) cat "$f" ;; esac
    done | goaccess - --log-format=CADDY --tz=America/Bogota \
        --anonymize-ip --ignore-crawlers --no-query-string --no-progress \
        --html-report-title="Visitas · Observatorio del Arbolado" \
        "$@" -o /out/report.tmp.html
    mv /out/report.tmp.html /out/report.html
' goaccess "${EXCLUDE[@]}"
echo "$(date -Is) report: deploy/stats/report.html"
