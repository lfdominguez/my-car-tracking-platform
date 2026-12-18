#!/usr/bin/env bash
# Move the database of a compose stack created before the `pgdata-ha` volume
# into that volume.
#
#   scripts/migrate-pgdata.sh [COPY_DIR]    (default: ./pgdata-migration-<UTC stamp>)
#
# Until then docker-compose.yml mounted its volume at /var/lib/postgresql/data,
# but timescaledb-ha keeps its cluster in /home/postgres/pgdata, so the data
# lived only in the db container's own filesystem. Recreating that container
# (which `docker compose up` does as soon as the db service changes) deletes it.
#
# Run this after pulling the new docker-compose.yml and BEFORE `docker compose up`.
# It stops the stack, copies the cluster out of the old container, recreates the
# db container on the new volume, copies the cluster in and starts the stack.
# The host copy is left in COPY_DIR as a fallback; delete it once the app looks
# right. Safe to re-run: it exits early once the db already uses the new mount.
#
# Env: COMPOSE (default "docker compose") = the compose command.
set -euo pipefail

compose="${COMPOSE:-docker compose}"
pgdata=/home/postgres/pgdata
dest="${1:-./pgdata-migration-$(date -u +%Y%m%dT%H%M%SZ)}"

old="$($compose ps -a -q db)"
if [ -z "$old" ]; then
  echo "no db container yet: nothing to migrate, just run docker compose up -d"
  exit 0
fi
if docker inspect -f '{{range .Mounts}}{{println .Destination}}{{end}}' "$old" | grep -qx "$pgdata"; then
  echo "db already stores its data on a volume at $pgdata: nothing to do"
  exit 0
fi

mkdir -p "$dest"
if [ -n "$(ls -A "$dest")" ]; then
  echo "refusing to copy into non-empty $dest" >&2
  exit 1
fi

# A clean shutdown, so the copied cluster needs no crash recovery.
$compose stop -t 60

# -a keeps owner and mode: Postgres refuses a data directory that is not 0700
# and owned by its own user.
docker cp -a "$old:$pgdata/." "$dest/"
if [ ! -f "$dest/data/PG_VERSION" ]; then
  echo "no cluster found in the old container ($dest/data/PG_VERSION missing); old container left untouched" >&2
  exit 1
fi
echo "cluster copied to $dest ($(du -sh "$dest" | cut -f1))"

# From here on the copy in $dest is the only one.
$compose create --force-recreate db
new="$($compose ps -a -q db)"
docker cp -a "$dest/." "$new:$pgdata/"

$compose up -d --wait db
$compose exec -T db sh -c \
  'psql -U "${POSTGRES_USER:-ctp}" -d "${POSTGRES_DB:-car_tracking}" -Atc "SELECT pg_size_pretty(pg_database_size(current_database()))"' \
  | sed 's/^/database size after migration: /'
$compose up -d

echo "done. Check the app, then delete $dest and the old volume (docker volume ls | grep pgdata)."
