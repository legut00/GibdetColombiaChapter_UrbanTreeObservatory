#!/usr/bin/env bash
# One-time preparation of a fresh Ubuntu 24.04 server (Lightsail or EC2), run as the
# default sudo user:  bash deploy/server-setup.sh
# Installs Docker, adds 2 GB of swap, turns on security updates, sets the Colombian
# time zone and schedules the nightly backup and visits report. Safe to run again.
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")/.." && pwd)"

sudo apt-get update
sudo DEBIAN_FRONTEND=noninteractive apt-get -y upgrade
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y \
    docker.io docker-compose-v2 rsync unattended-upgrades
sudo systemctl enable --now docker
sudo usermod -aG docker "$USER"

# Swap: a cushion for the 2 GB server (gunicorn workers + PostGIS).
if ! swapon --show | grep -q /swapfile; then
    sudo fallocate -l 2G /swapfile
    sudo chmod 600 /swapfile
    sudo mkswap /swapfile
    sudo swapon /swapfile
    echo '/swapfile none swap sw 0 0' | sudo tee -a /etc/fstab >/dev/null
fi
echo 'vm.swappiness=10' | sudo tee /etc/sysctl.d/99-swappiness.conf >/dev/null
sudo sysctl -p /etc/sysctl.d/99-swappiness.conf

sudo dpkg-reconfigure -f noninteractive unattended-upgrades
sudo timedatectl set-timezone America/Bogota

# Nightly backup at 02:00 (Bogotá), log in deploy/backups/backup.log.
mkdir -p "$APP_DIR/deploy/backups"
CRON="0 2 * * * cd $APP_DIR && bash deploy/backup.sh >> deploy/backups/backup.log 2>&1"
# Visits report at 02:30, from the access log (deploy/stats.sh).
STATS="30 2 * * * cd $APP_DIR && bash deploy/stats.sh >> deploy/backups/stats.log 2>&1"
{ crontab -l 2>/dev/null | grep -v -e 'deploy/backup.sh' -e 'deploy/stats.sh' || true
  echo "$CRON"; echo "$STATS"; } | crontab -

echo "Done. Log out and back in (docker group), then follow docs/deploy-aws.md."
