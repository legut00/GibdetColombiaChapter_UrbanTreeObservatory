#!/usr/bin/env bash
# Backup of the database (pg_dump, custom format) and the photos (media volume), kept on
# the server's disk and, if BACKUP_BUCKET is set, copied to that private bucket.
# Run from the app directory (cron does it nightly):  bash deploy/backup.sh
set -euo pipefail

cd "$(dirname "$0")/.."
set -a; . deploy/.env; set +a
DC=(docker compose -f compose.prod.yaml --env-file deploy/.env)
OUT="deploy/backups"
KEEP="${BACKUP_KEEP:-14}"
STAMP="$(date +%Y%m%d-%H%M%S)"
mkdir -p "$OUT"

"${DC[@]}" exec -T db pg_dump -U "${POSTGRES_USER:-uto}" -Fc "${POSTGRES_DB:-urban_tree_db}" \
    > "$OUT/db-$STAMP.dump"
"${DC[@]}" exec -T backend tar -C /app/media -czf - . > "$OUT/media-$STAMP.tar.gz"
# A dump that pg_restore can't read is not a backup.
"${DC[@]}" exec -T db pg_restore --list < "$OUT/db-$STAMP.dump" > /dev/null
echo "$(date -Is) backup $STAMP: db $(du -h "$OUT/db-$STAMP.dump" | cut -f1)," \
    "media $(du -h "$OUT/media-$STAMP.tar.gz" | cut -f1)"

# Local retention.
for kind in db media; do
    ls -1t "$OUT"/"$kind"-*.* 2>/dev/null | tail -n +"$((KEEP + 1))" | xargs -r rm -f
done

if [ -n "${BACKUP_BUCKET:-}" ]; then
    AWS=(docker run --rm -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY
         -e AWS_DEFAULT_REGION -v "$PWD/$OUT:/b" amazon/aws-cli)
    "${AWS[@]}" s3 cp "/b/db-$STAMP.dump" "s3://$BACKUP_BUCKET/uto/db-$STAMP.dump" --only-show-errors
    "${AWS[@]}" s3 cp "/b/media-$STAMP.tar.gz" "s3://$BACKUP_BUCKET/uto/media-$STAMP.tar.gz" --only-show-errors
    # Bucket retention: keep the newest KEEP of each kind (names sort by date).
    for kind in db media; do
        "${AWS[@]}" s3 ls "s3://$BACKUP_BUCKET/uto/" | awk '{print $4}' | grep "^$kind-" \
            | sort | head -n -"$KEEP" | while read -r old; do
                "${AWS[@]}" s3 rm "s3://$BACKUP_BUCKET/uto/$old" --only-show-errors
            done
    done
    echo "$(date -Is) copied to s3://$BACKUP_BUCKET/uto/"
fi
