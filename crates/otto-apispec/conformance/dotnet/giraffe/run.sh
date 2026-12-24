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
export TRUTH_UNNAMED='\{[a-z][0-9]+[^}]*\}'
export TRUTH_NAME="Giraffe" TRUTH_VERSION=8.4.1 TRUTH_HOW="the combinators of the running application, noted by copies of them (Giraffe cannot list a choose), and EndpointDataSource for its endpoint routes; every route called"
# Giraffe has no list of the routes in a choose. Copies of its combinators, opened after its own, note what they build.
cp truth/TruthGiraffe.fs .
perl -pi -e 's/^( *)open Giraffe$/$1open Giraffe\n$1open TruthGiraffe/; s/UseGiraffe (\S+)$/UseGiraffe(listed $1)/' Handlers.fs Endpoints.fs Program.fs
perl -pi -e 's/(?=<Compile Include="Models.fs")/<Compile Include="TruthGiraffe.fs" \/>/' Caves.fsproj
dotnet run -v q --disable-build-servers -m:4 --property:TreatWarningsAsErrors=false --property:WarningLevel=0
python3 "$here/../../tools/finish.py" truth.json "$here"
cp truth.json "$here/"
