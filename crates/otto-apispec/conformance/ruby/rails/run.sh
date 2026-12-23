#!/bin/sh
# Regenerates truth.json. Dependencies are installed in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook BUNDLE_PATH="$work/vendor" RAILS_ENV=production RACK_ENV=production SECRET_KEY_BASE=0123456789abcdef0123456789abcdef RAILS_LOG_LEVEL=error
bundle install --quiet --jobs 4
version=$(bundle exec ruby -e 'print Gem.loaded_specs[ARGV[0]].version' rails)
cat > truth_serve.sh <<'END'
set -eu
bundle exec ruby truth.rb > routes.tsv
exec bundle exec rackup -s webrick -o 127.0.0.1 -p "$PORT" > server.log 2>&1
END
python3 "$here/../../tools/serve.py" "sh truth_serve.sh" routes.tsv truth.json "Rails" "$version" \
  "the route set of the booted application and its engines (what bin/rails routes shows); every route called" 
# Rails asks with "Token", which is no registered scheme, and takes "Bearer" as well: the calls with a login above sent that.
python3 - <<'END'
import json
truth = json.load(open("truth.json"))
for op in truth["operations"]:
    if op.get("auth", {}).get("challenge", "").startswith("Token ") and 200 <= op.get("status_full", op["status_with_login"]) < 300:
        op["auth"]["any_of"] = [{"token": {"type": "http", "scheme": "bearer"}}]
json.dump(truth, open("truth.json", "w"), indent=1, ensure_ascii=False)
END
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
