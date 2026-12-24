#!/bin/sh
# Regenerates truth.json. Dependencies are installed in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook BUNDLE_PATH="$work/vendor" RACK_ENV=production APP_ENV=production
bundle install --quiet --jobs 4
version=$(bundle exec ruby -e 'print Gem.loaded_specs[ARGV[0]].version' grape)
cat > truth_serve.sh <<'END'
set -eu
bundle exec ruby truth.rb > routes.tsv
exec bundle exec rackup -s webrick -o 127.0.0.1 -p "$PORT" > server.log 2>&1
END
python3 "$here/../../tools/serve.py" "sh truth_serve.sh" routes.tsv truth.json "Grape" "$version" \
  "the routes of the API class; every route called" 
# A route that is stated twice stays one operation; the place of the second one must be pointed at.
python3 - <<'END'
import json
truth = json.load(open("truth.json"))
truth["runtime_only"] += json.load(open("repeated.json"))
json.dump(truth, open("truth.json", "w"), indent=1, ensure_ascii=False)
END
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
