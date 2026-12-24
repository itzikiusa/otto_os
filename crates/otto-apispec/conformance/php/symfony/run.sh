#!/bin/sh
# Regenerates truth.json. Dependencies are installed in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook PHP_CLI_SERVER_WORKERS=4 \
  APP_ENV=dev APP_DEBUG=1 APP_SECRET=0123456789abcdef
composer install --no-interaction --no-progress --quiet --ignore-platform-req=ext-*
version=$(composer show symfony/framework-bundle | sed -n 's/^versions : \* v*//p')
cat > truth_serve.sh <<'END'
set -eu
php bin/console debug:router --format=json > router.json
php truth.php router.json > routes.tsv
exec php -S "127.0.0.1:$PORT" -t public public/index.php > server.log 2>&1
END
python3 "$here/../../tools/serve.py" "sh truth_serve.sh" routes.tsv truth.json "Symfony" "$version" \
  "bin/console debug:router --format=json; every route called" 
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
