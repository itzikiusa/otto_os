import 'dart:io';

import 'package:angel3_container_mirrors/angel3_container_mirrors.dart';
import 'package:angel3_framework/angel3_framework.dart';
import 'package:angel3_static/angel3_static.dart';
import 'package:file/local.dart';

import 'src/fish.dart';
import 'src/staff_controller.dart';
import 'src/tank_controller.dart';

bool _login(RequestContext req, ResponseContext res) {
  if (req.headers?.value('authorization') != 'Bearer letmein') {
    throw AngelHttpException.notAuthenticated();
  }
  return true;
}

void _done(RequestContext req, ResponseContext res) {
  res.statusCode = 204;
}

/// Every route of the application.
Future<Angel> buildApp() async {
  final app = Angel(reflector: MirrorsReflector());

  app.get('/', (req, res) => 'aquarium');

  app.group('/api/v1', (router) {
    router.get('/fish', _list);
    router.post('/fish', _create);
    router.get('/fish/int:id', _show);
    router.put('/fish/int:id', _replace);
    router.delete('/fish/int:id', _done);
    router.patch('/fish/int:id/name', (req, res) async {
      await req.parseBody();
      return {'id': req.params['id'], 'name': req.bodyAsMap['name'] as String};
    });
    router.group('/filters', (filters) => filters.get('/:filter/size/double:size', (req, res) => req.params));
  });

  // Seven routes the framework adds for a service.
  app.use('/plants', MapService());

  await app.mountController<TankController>();
  await app.configure(StaffController().configureServer);

  app.head('/probe', _done);
  app.addRoute('OPTIONS', '/probe', _done);
  app.all('/any', _done);
  app.get('/safe', chain([_login, (req, res) => {'coins': 3}]));
  app.chain([_login]).post('/feed', _done);

  app.get('/races/:year([0-9]{4})', (req, res) => {'year': req.params['year']});
  app.get('/pages/:page?', _done);
  app.get('/pictures/photo-:name.png', (req, res) => {'name': req.params['name']});
  app.get('/files/*', _done);

  app.post('/photos', (req, res) async {
    await req.parseBody();
    final photo = req.uploadedFiles!.first;
    return {'name': photo.filename, 'caption': req.bodyAsMap['caption']};
  });

  const files = LocalFileSystem();
  final assets = VirtualDirectory(app, files, source: files.directory('public'), publicPath: '/assets');
  app.get('/assets/*', assets.handleRequest);

  for (final side in ['east', 'west']) {
    app.get('/sides/$side', _done);
  }
  app.post(Platform.environment['APP_HOOK_PATH']!, _done);

  app.fallback((req, res) => throw AngelHttpException.notFound());
  return app;
}

List<Fish> _list(RequestContext req, ResponseContext res) {
  final page = int.tryParse(req.queryParameters['page']?.toString() ?? '') ?? 1;
  final name = req.queryParameters['name'] ?? 'Nemo';
  return [Fish(id: page, name: '$name${req.headers?.value('X-Trace-Id') ?? ''}', fins: const [Fin('red', 2.5)])];
}

Future<Fish> _create(RequestContext req, ResponseContext res) async {
  await req.parseBody();
  final fish = Fish.fromJson(req.bodyAsMap);
  res.statusCode = 201;
  return fish;
}

Fish _show(RequestContext req, ResponseContext res) {
  final id = req.params['id'] as int;
  if (id == 0) throw AngelHttpException.notFound(message: 'no such fish');
  return Fish(id: id, name: 'Nemo', fins: const [Fin('red', 2.5)]);
}

Future<Fish> _replace(RequestContext req, ResponseContext res) async {
  await req.parseBody();
  final fish = Fish.fromJson(req.bodyAsMap);
  return Fish(id: req.params['id'] as int, name: fish.name, fins: fish.fins, caught: fish.caught);
}
