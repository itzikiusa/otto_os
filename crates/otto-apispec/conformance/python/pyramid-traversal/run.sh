#!/bin/sh
# Regenerates truth.json. Dependencies go to a throwaway environment outside this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook PYTHONDONTWRITEBYTECODE=1
in_env() { uv run --isolated --no-project --python 3.13 --with-requirements requirements.txt "$@"; }
version=$(in_env python -c "from importlib.metadata import version; print(version('pyramid'))")
in_env python "$here/../../tools/serve.py" "python truth.py" routes.tsv truth.json "Pyramid" "$version" \
  "the views in the introspector of the running application, each at the place of its context in the resource tree (confirmed by the lookup of Pyramid); every address called"
# A segment that is only looked up in the tree has no name of its own.
python3 -c "
import json
t = json.load(open('truth.json'))
for o in t['operations']:
    for p in o['parameters']:
        if p['name'] in ('box_id', 'letter_id', 'slot') and not o['path'].startswith('/loans'):
            p['unnamed'] = True
json.dump(t, open('truth.json', 'w'), indent=1)
"
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
