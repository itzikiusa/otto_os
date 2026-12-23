import 'dart:io';

import 'package:garage/app.dart';

Future<void> main() async {
  await buildApp().listen(int.parse(Platform.environment['PORT'] ?? '3000'), '127.0.0.1');
}
