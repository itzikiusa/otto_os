#!/bin/sh
# Regenerates truth.json. Dependencies go to a throwaway environment outside this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook PYTHONDONTWRITEBYTECODE=1
cp "$here/../../tools/django_routes.py" truth_routes.py
in_env() { uv run --isolated --no-project --python 3.13 --with-requirements requirements.txt "$@"; }
version=$(in_env python -c "from importlib.metadata import version; print(version('djangorestframework'))")
in_env python "$here/../../tools/serve.py" "python truth.py" routes.tsv truth.json "Django REST framework" "$version" \
  "the URL patterns of the running project (get_resolver()) with the actions that the routers bound to them; bodies of views with a serializer from the OpenAPI document that drf-spectacular 0.30.0 builds from the same classes; every route called" --style angle --types int=integer,float=number,uuid=uuid --openapi openapi.json
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
