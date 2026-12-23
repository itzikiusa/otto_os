import 'dart:convert';
import 'dart:io';

import 'package:conduit_core/conduit_core.dart';
import 'package:orchard/channel.dart';

/// Writes the framework's own OpenAPI document and the routes it knows no operations of, then serves.
Future<void> main() async {
  final document = await Application.document(OrchardChannel, ApplicationOptions(), {'name': 'orchard', 'version': '0.0.1'});
  final json = document.asMap();
  final paths = json['paths'] as Map<String, dynamic>;
  final rows = <String>[];
  for (final path in paths.keys.toList()) {
    final operations = paths[path] as Map<String, dynamic>;
    if (path.startsWith('/files')) {
      paths.remove(path);
      rows.add('GET\t/files/{path...}\tstatic');
    } else if (!operations.keys.any(['get', 'post', 'put', 'delete', 'patch', 'options'].contains)) {
      // A function takes every method.
      paths.remove(path);
      rows.add(path == '/live' ? 'GET\t/live\twebsocket' : 'ANY\t$path');
    }
  }
  File('openapi.json').writeAsStringSync(jsonEncode(json));
  File('routes.tsv').writeAsStringSync('${rows.join('\n')}\n');
  final app = Application<OrchardChannel>()
    ..options.address = InternetAddress.loopbackIPv4
    ..options.port = int.parse(Platform.environment['PORT']!);
  await app.startOnCurrentIsolate();
}
