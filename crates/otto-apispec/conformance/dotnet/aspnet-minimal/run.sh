#!/bin/sh
# Regenerates truth.json. Builds in a throwaway copy of this folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/truth.XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R "$here/." "$work"
cp "$here/../../tools/routes_to_truth.py" "$here/../../tools/openapi_to_truth.py" "$work/"
cd "$work"
export OBSERVE="$here/../../tools/observe.py" APP_HOOK_PATH=/from-env/hook TRUTH_GUESSED_200=1
cp "$here/../../tools/aspnet/TruthStartup.cs" .
export ASPNETCORE_URLS=http://127.0.0.1:0 ASPNETCORE_HOSTINGSTARTUPASSEMBLIES=Greenhouse Logging__LogLevel__Default=Error
export TRUTH_NAME="ASP.NET Core minimal APIs" TRUTH_OPENAPI=/openapi/v1.json
dotnet run -v q --disable-build-servers -m:4 --property:TreatWarningsAsErrors=false --property:WarningLevel=0
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
