#!/usr/bin/env bash
# Restore a backup made by deploy/backup.sh (or a pg_dump -Fc of the local database),
# replacing the current database and, if given, the photos.
#   bash deploy/restore.sh deploy/backups/db-XXXX.dump [deploy/backups/media-XXXX.tar.gz]
# Asks for confirmation; RESTORE_YES=1 skips it (for the restore drill).
set -euo pipefail

DUMP="${1:?usage: deploy/restore.sh db.dump [media.tar.gz]}"
MEDIA="${2:-}"
cd "$(dirname "$0")/.."
set -a; . deploy/.env; set +a
DC=(docker compose -f compose.prod.yaml --env-file deploy/.env)
USER_DB="${POSTGRES_USER:-uto}"
NAME_DB="${POSTGRES_DB:-urban_tree_db}"

if [ "${RESTORE_YES:-}" != 1 ]; then
    read -r -p "This REPLACES the database '$NAME_DB'${MEDIA:+ and the photos}. Type yes: " ok
    [ "$ok" = yes ] || { echo "Cancelled."; exit 1; }
fi

"${DC[@]}" up -d db
until "${DC[@]}" exec -T db pg_isready -U "$USER_DB" -q; do sleep 2; done
"${DC[@]}" stop backend || true

# Recreate the database empty (with PostGIS), then load the dump into it.
"${DC[@]}" exec -T db psql -U "$USER_DB" -d postgres -v ON_ERROR_STOP=1 -q \
    -c "DROP DATABASE IF EXISTS \"$NAME_DB\" WITH (FORCE);" \
    -c "CREATE DATABASE \"$NAME_DB\";"
"${DC[@]}" exec -T db pg_restore -U "$USER_DB" -d "$NAME_DB" --no-owner --no-privileges \
    --exit-on-error < "$DUMP"

if [ -n "$MEDIA" ]; then
    "${DC[@]}" run --rm --no-deps -T --entrypoint sh backend \
        -c 'find /app/media -mindepth 1 -delete && tar -C /app/media -xzf -' < "$MEDIA"
fi

"${DC[@]}" up -d
echo "Restored $DUMP${MEDIA:+ and $MEDIA}."
