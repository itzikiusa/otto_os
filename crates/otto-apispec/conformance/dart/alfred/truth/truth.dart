import 'dart:io';

import 'package:alfred/alfred.dart';
import 'package:garage/app.dart';

/// Writes app.routes, then serves the application.
Future<void> main() async {
  final app = buildApp();
  final rows = <String>[];
  for (final route in app.routes) {
    var path = route.route.startsWith('/') ? route.route : '/${route.route}';
    // Alfred matches with and without a trailing slash.
    path = path.replaceAll('//', '/').replaceFirst(RegExp(r'(?<=.)/$'), '');
    path = path.replaceAllMapped(
        RegExp(r':(\w+)(?::([^/]+))?'), (m) => m[2] == null ? '{${m[1]}}' : '{${m[1]}:${m[2]}}');
    var kind = path == '/*' ? 'implicit' : path.startsWith('/assets') ? 'static' : path == '/live' ? 'websocket' : '';
    path = path.replaceAll('/*/', '/{}/').replaceAll(RegExp(r'\*$'), kind == 'static' ? '{path...}' : '*');
    rows.add('${route.method == Method.all ? 'ANY' : route.method.name.toUpperCase()}\t$path\t$kind');
  }
  File('routes.tsv').writeAsStringSync('${rows.join('\n')}\n');
  await app.listen(int.parse(Platform.environment['PORT']!), '127.0.0.1');
}
