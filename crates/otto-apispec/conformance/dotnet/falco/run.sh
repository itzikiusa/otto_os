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
# The listing is C#: a library beside the F# project.
mkdir ../listing && cp "$here/../../tools/aspnet/TruthStartup.cs" ../listing/
cat > ../listing/Listing.csproj <<'XML'
<Project Sdk="Microsoft.NET.Sdk.Web"><PropertyGroup><TargetFramework>net10.0</TargetFramework><ImplicitUsings>enable</ImplicitUsings><Nullable>enable</Nullable><OutputType>Library</OutputType></PropertyGroup></Project>
XML
echo '<Project><ItemGroup><ProjectReference Include="../listing/Listing.csproj" /></ItemGroup></Project>' > Directory.Build.targets
export ASPNETCORE_HOSTINGSTARTUPASSEMBLIES=Listing ASPNETCORE_URLS=http://127.0.0.1:0 Logging__LogLevel__Default=Error
export TRUTH_NAME="Falco" TRUTH_VERSION=5.2.0
dotnet run -v q --disable-build-servers -m:4 --property:TreatWarningsAsErrors=false --property:WarningLevel=0
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
