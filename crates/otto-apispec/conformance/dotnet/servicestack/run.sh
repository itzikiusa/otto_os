#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/app"
cp -R "$here/." "$work/app"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/app/"
cd "$work/app"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook LOGIN="Bearer letmein"
cp "$here/../../tools/aspnet/TruthStartup.cs" .
export ASPNETCORE_HOSTINGSTARTUPASSEMBLIES=Vineyard ASPNETCORE_URLS=http://127.0.0.1:0 Logging__LogLevel__Default=Error
export TRUTH_NAME="ServiceStack" TRUTH_VERSION=10.6.0
export TRUTH_SKIP='^/(metadata|json|jsv|xml|types|auto|schema|operations|ui|admin-ui)\b|\.\{format\}|^/\{format\}|\[\]|^/api(/\{.*|/(Type|Metadata|Admin|AutoQuery|GetNav).*)?$' TRUTH_IMPLICIT='^/api/'
dotnet run -v q --disable-build-servers -m:4 --property:TreatWarningsAsErrors=false --property:WarningLevel=0
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
