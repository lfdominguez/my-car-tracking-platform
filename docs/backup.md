# Backups, restore and data retention

These commands assume the `docker compose` stack from the README, run from the repository root.

## Back up

```bash
scripts/backup.sh /srv/backups
```

Each run writes a timestamped folder with two files:

- `db.dump`: the whole database (`pg_dump -Fc`), checked with `pg_restore --list` before the
  script reports success.
- `uploads.tar.gz`: car photos and other uploads, which live outside the database.

The newest 14 backups are kept (`KEEP=30 scripts/backup.sh …` to change that). Run it daily
from cron and copy the folder off the machine:

```cron
15 3 * * *  cd /srv/car-tracking && scripts/backup.sh /srv/backups
```

Your `.env` is not part of the backup. Keep a copy of it somewhere safe: without the same
`SECRETS_KEY` the stored API keys cannot be decrypted, and without the same
`DEVICE_TOKEN_PEPPER` every phone has to be provisioned again.

## Restore

Restore into the same `timescale/timescaledb-ha` image version the backup came from
(TimescaleDB refuses a dump from another extension version). `B` is the backup folder.

```bash
B=/srv/backups/20261218T031500Z
docker compose up -d db
docker compose stop app

# Start from an empty database.
docker compose exec -T db sh -c 'psql -U "$POSTGRES_USER" -d postgres \
  -c "DROP DATABASE IF EXISTS \"$POSTGRES_DB\"" -c "CREATE DATABASE \"$POSTGRES_DB\""'

# TimescaleDB restore mode around pg_restore.
docker compose exec -T db sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" \
  -c "CREATE EXTENSION IF NOT EXISTS timescaledb" -c "SELECT timescaledb_pre_restore()"'
docker compose exec -T db sh -c 'pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner' \
  < "$B/db.dump"
docker compose exec -T db sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" \
  -c "SELECT timescaledb_post_restore()"'

# Uploads.
docker compose run --rm --no-deps -T --entrypoint tar app -C /app/data/uploads -xzf - \
  < "$B/uploads.tar.gz"

docker compose up -d
```

A clean restore prints no `pg_restore` errors; any error means it is incomplete. (The
`circular foreign-key constraints … continuous_agg` warning that `pg_dump` prints during a
backup is expected and harmless.)

## Data retention

- **Raw trip points:** each car has an optional retention period (car page → Data retention,
  or `PUT /api/cars/{id}/retention` with `{"raw_retention_days": 30}`; at least 30 days, `null`
  keeps everything). Past it, the GPS/OBD points of old trips are deleted; the trip itself, its
  statistics and its simplified route stay.
- **Security log:** `AUDIT_RETENTION_DAYS` (default 365).

Retention deletes data for good, backups included once they rotate out.
