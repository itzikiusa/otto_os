import 'dart:io';

import 'package:parcels_server/server.dart';

/// Writes the methods of the endpoint dispatcher, then answers for both servers on one port.
Future<void> main() async {
  final pod = build(['--mode', 'development']);
  await pod.start();
  final rows = <String>[
    for (final connector in pod.endpoints.connectors.values)
      for (final method in connector.methodConnectors.values)
        if (method.runtimeType.toString() == 'MethodConnector') 'POST\t/${connector.name}/${method.name}',
    'GET\t/depots',
    'PUT\t/depots/{depot}/doors/{door}',
    'DELETE\t/depots/{depot}/doors/{door}',
    'GET\t/assets/{path...}\tstatic',
    'POST\t/from-env/hook',
    'GET\t/v1/websocket\twebsocket',
    'GET\t/livez\timplicit',
    'GET\t/readyz\timplicit',
    'GET\t/startupz\timplicit',
  ];
  File('routes.tsv').writeAsStringSync('${rows.join('\n')}\n');
  final client = HttpClient();
  final front = await HttpServer.bind('127.0.0.1', int.parse(Platform.environment['PORT']!));
  await for (final request in front) {
    final web = ['depots', 'assets', 'from-env'].any((p) => request.uri.path.startsWith('/$p'));
    final port = int.parse(Platform.environment[web ? 'SERVERPOD_WEB_SERVER_PORT' : 'SERVERPOD_API_SERVER_PORT']!);
    final call = await client.open(request.method, '127.0.0.1', port, request.uri.toString());
    call.followRedirects = false;
    for (final name in ['content-type', 'authorization']) {
      final value = request.headers.value(name);
      if (value != null) call.headers.set(name, value);
    }
    call.contentLength = request.contentLength;
    await call.addStream(request);
    final answer = await call.close();
    request.response.statusCode = answer.statusCode;
    final type = answer.headers.value('content-type');
    type == null ? request.response.headers.removeAll('content-type') : request.response.headers.set('content-type', type);
    await request.response.addStream(answer);
    await request.response.close();
  }
}
