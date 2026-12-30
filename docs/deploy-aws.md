# Deploying on AWS

One small server runs the whole stack with `compose.prod.yaml`:
- PostGIS;
- Django under gunicorn;
- the public nginx with the Leptos build;
- Caddy in front, for https.

Data and photos stay on the server's disk. Every night `deploy/backup.sh` dumps both and copies them to a private bucket.

```
Internet ──443──> Caddy ──> web (nginx: app + /api/) ──> backend (gunicorn) ──> db (PostGIS)
                  volumes: postgres_data, media_volume, caddy_data
SSH (22) from known IPs only; the Django admin through an SSH tunnel, never public.
```

| File | Purpose |
|---|---|
| `compose.prod.yaml` | Production services. The database and backend have no public ports. |
| `deploy/Caddyfile` | https with Let's Encrypt, security headers, `noindex`. |
| `deploy/.env.example` | Template for the server's `deploy/.env`, which holds the secrets and is never committed. |
| `deploy/server-setup.sh` | One-time preparation of a fresh Ubuntu 24.04 server. |
| `deploy/ship.sh` | Release from the workstation. |
| `deploy/backup.sh` / `deploy/restore.sh` | Nightly backup, and restore of a backup or a local dump. |
| `backend/config/settings/prod.py` | Production settings, read from the environment. |

## 1. Server and account

Recommended setup:
- **Lightsail, Linux/Unix, Ubuntu 24.04, 2 GB bundle** (US$12/month, 60 GB SSD, 3 TB transfer, static IP included);
- the project's region (accounts created with the new sign-up allow only one: here `us-east-2`, Ohio);
- instance architecture **x86_64**, the same as the workstation that builds the frontend image.

An EC2 `t3.small` works the same way: add a 30 GB gp3 disk and an Elastic IP, and open the same ports.

Steps on a new account:
1. Turn on MFA for the root user, and create an IAM user or Identity Center user for daily work.
2. Create a Zero spend budget and a US$20 monthly budget, both in Billing → Budgets.
3. Create the instance. Use your own SSH key, or import the deploy key's public part (`~/.ssh/uto_aws_ed25519.pub`).
4. Attach a **static IP**.
5. In the instance's Networking tab, keep 22, 80 and 443 open, and restrict 22 to your IP.
6. Turn on **automatic snapshots** (daily, 7 kept) in the instance's Snapshots tab.
7. Point the domain's **A record** to the static IP.
8. Create a **private bucket** for backups (a Lightsail bucket, US$1/month for 5 GB), and an access key limited to that bucket.

## 2. First deployment

On the workstation:
```bash
# Copy the sources and the frontend image, then build the backend (needs deploy/.env, see below).
rsync -az -e "ssh -i ~/.ssh/uto_aws_ed25519" deploy ubuntu@<IP>:uto/
ssh -i ~/.ssh/uto_aws_ed25519 ubuntu@<IP> 'bash uto/deploy/server-setup.sh'
```

On the server (log in again so the docker group applies):
```bash
cd ~/uto
cp deploy/.env.example deploy/.env && chmod 600 deploy/.env
nano deploy/.env    # DOMAIN, SECRET_KEY, POSTGRES_PASSWORD, BACKUP_* (generate secrets as noted there)
```

Back on the workstation:
```bash
deploy/ship.sh ubuntu@<IP>     # frontend image + sources + backend build + up -d
```

## 3. Initial data

Dump the local database and photos, then restore them on the server:
```bash
docker compose up -d db
docker compose exec -T db pg_dump -U postgres -Fc urban_tree_db > db-initial.dump
docker run --rm -v gibdetcolombiachapter_urbantreeobservatory_media_volume:/m alpine \
    tar -C /m -czf - . > media-initial.tar.gz
scp -i ~/.ssh/uto_aws_ed25519 db-initial.dump media-initial.tar.gz ubuntu@<IP>:uto/
ssh -i ~/.ssh/uto_aws_ed25519 ubuntu@<IP> \
    'cd uto && bash deploy/restore.sh db-initial.dump media-initial.tar.gz && rm db-initial.dump media-initial.tar.gz'
```

The local accounts come along with the dump:
- review them in the admin;
- give each person a strong password;
- create a new superuser if needed (`docker compose -f compose.prod.yaml --env-file deploy/.env exec backend python manage.py createsuperuser`).

## 4. Django admin (through an SSH tunnel)

The admin listens only on the server's loopback:
```bash
ssh -i ~/.ssh/uto_aws_ed25519 -L 8000:127.0.0.1:8000 ubuntu@<IP>
# then open http://localhost:8000/es/admin/ on the workstation
```

Field proposals are approved in the app itself, under Reports, from a computer. The admin is only for users and permissions.

## 5. Backups and restore

`deploy/backup.sh` runs from cron every night at 02:00 Bogotá time. Each run:
- writes `pg_dump -Fc` and a tar of the photos to `deploy/backups/`;
- checks that the dump is readable;
- copies both to `s3://$BACKUP_BUCKET/uto/`;
- keeps the newest `BACKUP_KEEP` copies of each kind, locally and in the bucket (2 on the server since 2026-12-30: today and yesterday; the disk is included in the plan, but older copies are not needed).

The log is `deploy/backups/backup.log`.

The Lightsail snapshots, kept for 7 days, cover the whole machine. Once a month, also copy one backup to the workstation (`scp`), so a copy exists outside AWS.

To restore on the same server:
```bash
bash deploy/restore.sh deploy/backups/db-<stamp>.dump deploy/backups/media-<stamp>.tar.gz
```

To restore from the bucket on a new server:
1. Run §2 on the new server.
2. Download the backup with `docker run --rm -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY -v $PWD:/b amazon/aws-cli s3 cp s3://<bucket>/uto/<file> /b/`.
3. Run `restore.sh`.

**Drill before relying on it** (and before recording the demo):
1. Restore last night's backup on a temporary instance created from a snapshot.
2. Compare the row counts of `biodiversity_biodiversityrecord`, `fieldwork_fieldproposal` and `fieldwork_treephoto`.
3. Delete the temporary instance.

## 6. Releases and rollback

To release, run `deploy/ship.sh ubuntu@<IP>`. It tags images with the date (`uto-frontend:20261228-2100`) and as `latest`.

To roll back, on the server:
```bash
docker tag uto-frontend:<previous> uto-frontend:latest
docker tag uto-backend:<previous> uto-backend:latest
docker compose -f compose.prod.yaml --env-file deploy/.env up -d
```

Migrations run when the backend starts. A release with migrations is rolled back by restoring the backup taken before it.

## Field photos

Photos arrive at full size from the phone. The server stores each one as a JPEG of at
most 1600 px plus a 400 px thumbnail, both without metadata (GPS, phone model). A 3.4 MB
phone photo becomes about 325 KB.

Photos stored before this existed are reduced with a management command:

```bash
DC="docker compose -f compose.prod.yaml --env-file deploy/.env"
$DC exec backend python manage.py shrink_field_photos            # report only
$DC exec backend python manage.py shrink_field_photos --apply    # keeps the originals
```

After archiving the originals, `--delete-originals` frees their space.

## Usage

Two views, neither with third-party trackers, cookies or a script in the page:

- **Public visits.** Caddy writes every request to `deploy/logs/access.log` on the server
  (JSON, rolled at 20 MB, kept one year, Cookie and Authorization headers blanked).
  Every night at 02:30 `deploy/stats.sh` runs GoAccess over it and writes
  `deploy/stats/report.html`: unique visitors per day, pages and API calls, phone or
  computer, browsers, referrers. IPs are anonymized and known robots left out. To see
  it, from the workstation (refreshes it first):

  ```bash
  deploy/stats-open.sh ubuntu@<server-ip>
  ```

  To leave the team's own office out, set `STATS_EXCLUDE_IPS="a.b.c.d ..."` in
  `deploy/.env`. History starts when the log was enabled; the containers' own logs
  are lost at each release.

- **Field team.** Reports → *Actividad del equipo de campo* (reviewers only): proposals
  per week, approved / pending / rejected, and per person their last sign-in and last
  proposal. Built from the database (`/api/v1/fieldwork/activity/`).

## 7. Checks after each deployment

1. `https://<domain>` has a valid certificate, and `http://` redirects to it.
2. `curl -sI https://<domain>/` shows `x-robots-tag: noindex`.
3. The map draws the comunas and then the trees when zooming in.
4. Signing in works.
5. Reports shows the approval tray. On a phone it shows only the read-only banner.
6. A tree with photos (70101, 67400) shows them in its sheet.
7. `docker compose -f compose.prod.yaml --env-file deploy/.env ps` shows all services up.
8. After `sudo reboot`, everything comes back by itself.
9. The next morning, `backup.log` shows the night's backup and the bucket has it.

## Tested locally

The whole stack was run on the workstation with `DOMAIN=localhost` and Caddy's internal certificate, on ports 8880/8443. The following worked:
- restore of the development database (counts identical);
- https;
- `noindex` and robots.txt;
- API and photos;
- sign-in;
- the Reports tray;
- the admin through the loopback port;
- a backup→restore round trip.

Not tested locally:
- the copy to the bucket;
- the Let's Encrypt certificate (it needs the real domain).
