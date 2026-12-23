import 'dart:io';

import 'package:serverpod/serverpod.dart';

import 'src/generated/serverpod.dart' as generated;
import 'src/web/routes/depot_routes.dart';

/// The starting point of the server.
Future<void> run(List<String> args) => build(args).start();

Serverpod build(List<String> args) {
  final pod = generated.Serverpod(
    args,
    authenticationHandler: (session, token) async =>
        token == 'letmein' ? AuthenticationInfo('bo', {}, authId: '1') : null,
  );

  // The pages and hooks of the web server, beside the endpoints of the API server.
  pod.webServer.addRoute(DepotRoute(), '/depots');
  pod.webServer.addRoute(DepotDoorRoute(), '/depots/:depot/doors/:door');
  pod.webServer.addRoute(StaticRoute.directory(Directory('web/static')), '/assets');
  pod.webServer.addRoute(HookRoute(), Platform.environment['APP_HOOK_PATH']!);
  return pod;
}
