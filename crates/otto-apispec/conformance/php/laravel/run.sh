#!/bin/sh
# Regenerates truth.json. Dependencies are installed in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook PHP_CLI_SERVER_WORKERS=4 \
  APP_KEY=base64:MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY= SESSION_DRIVER=array CACHE_STORE=array LOG_CHANNEL=null APP_ENV=local APP_DEBUG=false
composer install --no-interaction --no-progress --quiet --ignore-platform-req=ext-*
version=$(composer show laravel/framework | sed -n 's/^versions : \* v*//p')
cat > truth_serve.sh <<'END'
set -eu
php truth.php > routes.tsv
exec php -S "127.0.0.1:$PORT" -t public public/index.php > server.log 2>&1
END
python3 "$here/../../tools/serve.py" "sh truth_serve.sh" routes.tsv truth.json "Laravel" "$version" \
  "the route collection of the booted application (what artisan route:list shows); every route called" 
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
