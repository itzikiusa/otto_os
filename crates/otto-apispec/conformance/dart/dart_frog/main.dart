import 'dart:io';

import 'package:dart_frog/dart_frog.dart';

/// The entry point of the application: the hook of the port office first, then the routes folder.
Future<HttpServer> run(Handler handler, InternetAddress ip, int port) {
  final hooks = Router()..post(Platform.environment['APP_HOOK_PATH']!, (RequestContext context) => Response(statusCode: 204));
  return serve(Cascade().add(hooks.call).add(handler).handler, ip, port);
}
