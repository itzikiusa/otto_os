import 'dart:io';

import 'package:angel3_framework/http.dart';
import 'package:aquarium/app.dart';

/// Writes app.routes, then serves the application.
Future<void> main() async {
  final app = await buildApp();
  final rows = <String>[];
  for (final route in app.routes) {
    var path = '/${route.path}'.replaceAll(RegExp('/+'), '/').replaceFirst(RegExp(r'(?<=.)/$'), '');
    path = path.replaceAllMapped(RegExp(r'(?:(int|double|num)|)?:(\w+)(\?)?(?:\(((?:[^()])+)\))?'), (m) {
      final rule = m[1] ?? m[4];
      return '{${m[2]}${m[3] ?? ''}${rule == null ? '' : ':$rule'}}';
    });
    var kind = path.startsWith('/assets') ? 'static' : path == '/*' ? 'implicit' : '';
    // A service has six documented operations. The framework adds two more and two that only refuse.
    if (['DELETE /plants', 'PUT /plants', 'PATCH /plants', 'POST /plants/{id}'].contains('${route.method} $path')) kind = 'implicit';
    if (kind == 'static') path = path.replaceFirst('*', '{path...}');
    rows.add('${route.method == '*' ? 'ANY' : route.method}\t$path\t$kind');
  }
  File('routes.tsv').writeAsStringSync('${rows.toSet().join('\n')}\n');
  await AngelHttp(app).startServer('127.0.0.1', int.parse(Platform.environment['PORT']!));
}
