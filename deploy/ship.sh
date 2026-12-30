#!/usr/bin/env bash
# From the workstation: build the frontend image here, copy it and the backend sources to
# the server, build the backend there and restart the stack.
#   deploy/ship.sh ubuntu@<server-ip>   [SSH_KEY=~/.ssh/uto_aws_ed25519]
set -euo pipefail

HOST="${1:?usage: deploy/ship.sh user@host}"
KEY="${SSH_KEY:-$HOME/.ssh/uto_aws_ed25519}"
SSH=(ssh -i "$KEY" -o StrictHostKeyChecking=accept-new)
REPO="$(cd "$(dirname "$0")/.." && pwd)"
RELEASE="$(date +%Y%m%d-%H%M)"
REMOTE_DIR="uto"

cd "$REPO"
echo "== frontend image $RELEASE (built locally)"
docker build -f frontend/Dockerfile.public -t "uto-frontend:$RELEASE" frontend
docker tag "uto-frontend:$RELEASE" uto-frontend:latest
docker save "uto-frontend:$RELEASE" uto-frontend:latest | gzip \
    | "${SSH[@]}" "$HOST" 'gunzip | docker load'

echo "== sources"
rsync -az --delete -e "${SSH[*]}" \
    --exclude '.venv/' --exclude '__pycache__/' --exclude '.pytest_cache/' \
    --exclude '.ruff_cache/' --exclude '.coverage' --exclude 'media/' \
    --exclude 'staticfiles/' \
    backend compose.prod.yaml "$HOST:$REMOTE_DIR/"
rsync -az -e "${SSH[*]}" --exclude '.env' --exclude 'backups/' --exclude 'logs/' \
    --exclude 'stats/' \
    deploy "$HOST:$REMOTE_DIR/"

echo "== backend build and restart"
"${SSH[@]}" "$HOST" "cd $REMOTE_DIR && test -f deploy/.env && \
    docker compose -f compose.prod.yaml --env-file deploy/.env build backend && \
    docker tag uto-backend:latest uto-backend:$RELEASE && \
    docker compose -f compose.prod.yaml --env-file deploy/.env up -d && \
    docker image prune -f >/dev/null && \
    docker compose -f compose.prod.yaml --env-file deploy/.env ps"
echo "Released $RELEASE"
