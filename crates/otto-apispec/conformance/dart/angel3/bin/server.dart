import 'dart:io';

import 'package:angel3_framework/http.dart';
import 'package:aquarium/app.dart';

Future<void> main() async =>
    AngelHttp(await buildApp()).startServer('127.0.0.1', int.parse(Platform.environment['PORT'] ?? '3000'));
