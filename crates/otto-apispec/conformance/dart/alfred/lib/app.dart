import 'dart:async';
import 'dart:io';

import 'package:alfred/alfred.dart';
import 'package:alfred/src/type_handlers/websocket_type_handler.dart';

import 'src/bike.dart';
import 'src/bike_routes.dart';

const _version = 'v1';

FutureOr<dynamic> login(HttpRequest req, HttpResponse res) {
  if (req.headers.value('Authorization') != 'Bearer letmein') {
    throw AlfredException(401, {'message': 'please log in'});
  }
}

dynamic _done(HttpRequest req, HttpResponse res) {
  res.statusCode = HttpStatus.noContent;
  return res.close();
}

/// Every route of the application.
Alfred buildApp() {
  final app = Alfred(logLevel: LogType.error);

  // Not a route: runs before the ones below and answers nothing itself.
  app.all('*', cors(origin: '*'));

  app.get('/', (req, res) => 'garage');
  registerBikes(app.route('/api/$_version/bikes'));

  final staff = app.route('staff', middleware: [login]);
  staff.get('/rota', (req, res) => [
        {'driver': 'Bo', 'hours': 8}
      ]);
  staff.route('people').delete('/:name', _done);

  app.head('/probe', _done);
  app.options('/probe', _done);
  app.all('/any', _done);
  app.get('/safe', (req, res) => {'coins': 3}, middleware: [login]);

  app.get('/races/:year:uint/:code:[a-z]{3}', (req, res) => {'year': req.params['year'], 'code': req.params['code']});
  app.get('/tags/:tag:uuid', _done);
  app.get('/rooms/*/key', _done);
  app.get('/assets/*', (req, res) => Directory('public'));
  app.get('/manual', (req, res) {
    res.setDownload(filename: 'manual.txt');
    return File('public/logo.txt');
  });

  app.post('/intake', (req, res) async {
    final bike = Bike.fromJson(await req.bodyAsJsonMap);
    res.statusCode = 201;
    return bike;
  });
  app.post('/photos', (req, res) async {
    final body = await req.bodyAsJsonMap;
    final photo = body['photo'];
    if (photo is! HttpBodyFileUpload) throw AlfredException(400, 'no photo');
    return {'name': photo.filename, 'caption': body['caption']};
  });

  app.get('/live', (req, res) => WebSocketSession(onMessage: (socket, data) => socket.send(data)));

  for (final side in ['east', 'west']) {
    app.get('/sides/$side', _done);
  }
  app.post(Platform.environment['APP_HOOK_PATH']!, _done);
  return app;
}
