#!/usr/bin/env bash
# Deploy the committed code (HEAD) to the server and restart HypeUp.
#
# Usage:  DEPLOY_HOST=root@your-server ./deploy/deploy.sh
#
# The source is sent over SSH (no GitHub access needed on the server),
# built there in release mode, and the new binary replaces the old one.
# The database (data/) and the server's .env are never touched.
set -euo pipefail

HOST="${DEPLOY_HOST:?Set DEPLOY_HOST, e.g. DEPLOY_HOST=root@203.0.113.10}"
DIR="${DEPLOY_DIR:-/var/www/hypeup.dharma.co.id}"

cd "$(git rev-parse --show-toplevel)"
if [ -n "$(git status --porcelain)" ]; then
    echo "Warning: uncommitted changes are NOT deployed (only HEAD is)." >&2
fi
echo "Deploying $(git log -1 --format='%h %s') to $HOST:$DIR"

git archive --format=tar HEAD | ssh "$HOST" "
    set -e
    rm -rf '$DIR/source.new' && mkdir -p '$DIR/source.new'
    tar -x -C '$DIR/source.new'
    # Keep the build cache (target/) between deploys for faster builds.
    if [ -d '$DIR/source/target' ]; then mv '$DIR/source/target' '$DIR/source.new/'; fi
    rm -rf '$DIR/source' && mv '$DIR/source.new' '$DIR/source'
    cd '$DIR/source'
    \$HOME/.cargo/bin/cargo build --release --locked
    install -m 755 target/release/hypeup '$DIR/hypeup'
    systemctl restart hypeup
    sleep 2
    systemctl is-active hypeup
"
echo "Done."
