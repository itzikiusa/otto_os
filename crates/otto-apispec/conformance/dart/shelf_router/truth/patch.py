"""Makes a throwaway copy of the shelf_router package whose Router remembers what it registers.
Its matching is not changed. Used by run.sh only."""
import json
import pathlib
import shutil
import urllib.parse

packages = json.load(open(".dart_tool/package_config.json"))["packages"]
root = next(p["rootUri"] for p in packages if p["name"] == "shelf_router")
shutil.copytree(urllib.parse.unquote(root.removeprefix("file://")), "patched")
file = pathlib.Path("patched/lib/src/router.dart")
text = file.read_text()


def put(after, line):
    global text
    assert text.count(after) == 1, after
    text = text.replace(after, after + line)


put("  final _routes = Trie();", "\n  static Router? found;\n  final declared = <(String, String)>[];\n  final mounts = <(String, Handler)>[];\n")
put("    verb = verb.toUpperCase();\n", "    declared.add((verb, route));\n")
put("  void all(String route, Function handler) {\n", "    if (!route.endsWith('<path|[^]*>') && !mounts.any((m) => m.$1 == route)) declared.add(('ANY', route));\n")
put("  void mount(String prefix, Handler handler) {\n", "    mounts.add((prefix, handler));\n")
put("  Future<Response> call(Request request) async {\n", "    if (request.method == 'DISCOVER') {\n      found = this;\n      return Response.ok('');\n    }\n")
file.write_text(text)
open("pubspec_overrides.yaml", "w").write("dependency_overrides:\n  shelf_router:\n    path: patched\n")
