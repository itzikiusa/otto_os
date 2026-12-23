import 'dart:io';

import 'package:quarry/app.dart';
import 'package:shelf/shelf.dart';
import 'package:shelf/shelf_io.dart' as io;
import 'package:shelf_router/shelf_router.dart';

final rows = <String>[];

String braces(String route) => route.replaceAllMapped(RegExp(r'<([^>|]+)(?:\|([^>]*))?>'), (m) => m[2] == null ? '{${m[1]}}' : '{${m[1]}:${m[2]}}');

Future<void> walk(Router router, String prefix) async {
  for (final (verb, route) in router.declared) {
    var path = prefix + route;
    if (!prefix.endsWith('/') && prefix.isNotEmpty && route == '/') {
      rows.add('$verb\t${braces(path)}\timplicit');
      path = prefix;
    } else if (prefix.endsWith('/')) {
      path = prefix + route.substring(1);
    }
    rows.add('$verb\t${braces(path)}');
    if (verb == 'GET' && !router.declared.contains(('HEAD', route))) rows.add('HEAD\t${braces(path)}\timplicit');
  }
  for (final (mount, handler) in router.mounts) {
    Router.found = null;
    await handler(Request('DISCOVER', Uri.parse('http://localhost/'), headers: {'authorization': 'Bearer letmein'}));
    await walk(Router.found!, prefix.endsWith('/') ? prefix + mount.substring(1) : prefix + mount);
  }
}

Future<void> main() async {
  final router = buildRouter();
  await walk(router, '');
  File('routes.tsv').writeAsStringSync(rows.map((r) => '$r\n').join());
  final server = await io.serve(buildHandler(), '127.0.0.1', 0);
  final lock = RegExp(r'shelf_router:\n(?:    .*\n|      .*\n)*?    version: "([^"]+)"').firstMatch(File('version.txt').readAsStringSync())![1]!;
  final run = await Process.run('python3', ['routes_to_truth.py', 'routes.tsv', 'truth.json', 'shelf_router', lock,
    'the Router of a copy of the package that remembers what it registers (the package keeps its table private); every route called', '--base', 'http://127.0.0.1:${server.port}']);
  stderr.write(run.stderr);
  exit(run.exitCode);
}
