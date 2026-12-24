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
version=$(in_env python -c "from importlib.metadata import version; print(version('starlette'))")
in_env python "$here/../../tools/serve.py" "python truth.py" routes.tsv truth.json "Starlette" "$version" \
  "app.routes of the running application, walked through its mounts and hosts; every route called" --types int=integer,float=number,uuid=uuid
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
