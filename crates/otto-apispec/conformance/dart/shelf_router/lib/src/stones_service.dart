import 'package:shelf/shelf.dart';
import 'package:shelf_router/shelf_router.dart';

part 'stones_service.g.dart';

class StonesService {
  @Route.get('/')
  Response all(Request request) => Response.ok('[]');

  @Route.post('/')
  Future<Response> add(Request request) async => Response(201, body: await request.readAsString());

  @Route.get('/<stoneId>')
  Response one(Request request, String stoneId) => Response.ok(stoneId);

  @Route('LOCK', '/<stoneId>/lock')
  Response lock(Request request, String stoneId) => Response(204);

  @Route.mount('/cuts/')
  Router get cuts => Router()..get('/<cut>', (Request request, String cut) => Response.ok(cut));

  Router get router => _$StonesServiceRouter(this);
}
