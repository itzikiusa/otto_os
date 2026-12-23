import 'dart:convert';
import 'dart:io' show Platform;

import 'package:shelf/shelf.dart';
import 'package:shelf_router/shelf_router.dart';

import 'src/login.dart';
import 'src/paths.dart';
import 'src/stones_service.dart';
import 'src/trucks.dart';

Router buildRouter() {
  final app = Router(notFoundHandler: (Request r) => Response.notFound('no such page'));

  app.get('/', (Request request) => Response.ok('quarry'));
  app.get(Paths.health, _health);
  app.head('/probe', (Request r) => Response(204));
  app.options('/probe', (Request r) => Response(204));
  app.connect('/tunnel', (Request r) => Response(204));
  app.trace('/trace', (Request r) => Response(204));
  app.all('/echo', (Request r) => Response.ok(r.method));
  app.add('PROPFIND', '/cache', (Request r) => Response(204));

  // Parameters, one with a pattern, one that takes the rest.
  app.get('/layers/<layer>/samples/<sample|[0-9]+>', (Request r, String layer, String sample) {
    return Response.ok(jsonEncode({'layer': layer, 'sample': int.parse(sample)}), headers: {'content-type': 'application/json'});
  });
  app.get('/files/<path|.*>', (Request r, String path) => Response.ok(path));

  app
    ..put('/crane/<id>', _moveCrane)
    ..patch('/crane/<id>', _moveCrane)
    ..delete('/crane/<id>', (Request r, String id) => Response(204));

  app.mount('/api/stones/', StonesService().router.call);
  app.mount(Paths.trucks, const Pipeline().addMiddleware(requireToken()).addHandler(trucksRouter().call));

  for (final belt in ['north', 'south']) {
    app.get('/belts/$belt', (Request r) => Response.ok(belt));
  }
  app.get(Platform.environment['FEED_PATH'] ?? '/feed.xml', (Request r) => Response.ok('<x/>'));
  app.post(Platform.environment['APP_HOOK_PATH']!, (Request r) => Response(204));
  return app;
}

Handler buildHandler() => const Pipeline().addMiddleware(createMiddleware()).addHandler(buildRouter().call);

Response _health(Request request) => Response.ok('ok');

Future<Response> _moveCrane(Request request, String id) async {
  final body = jsonDecode(await request.readAsString()) as Map<String, dynamic>;
  if (body['x'] == null) {
    return Response.badRequest(body: jsonEncode({'error': 'x is needed'}));
  }
  return Response.ok(jsonEncode({'id': id, 'x': body['x']}), headers: {'content-type': 'application/json'});
}
