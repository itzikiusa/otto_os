import 'package:conduit_core/conduit_core.dart';

import '../tree.dart';

class TreeController extends ResourceController {
  @Bind.header('X-Trace-Id')
  String? trace;

  @Operation.get()
  Future<Response> list({@Bind.query('page') int page = 1, @Bind.query('name') String? name}) async =>
      Response.ok([_sample(page, '${name ?? 'Elstar'}${trace ?? ''}')]);

  @Operation.post()
  Future<Response> plant(@Bind.body() Tree tree) async => Response.created('/api/v1/trees/${tree.id}', body: tree);

  @Operation.get('id')
  Future<Response> show(@Bind.path('id') int id) async =>
      id == 0 ? Response.notFound(body: {'message': 'no such tree'}) : Response.ok(_sample(id, 'Elstar'));

  @Operation.put('id')
  Future<Response> replace(@Bind.path('id') int id, @Bind.body() Tree tree) async => Response.ok(tree..id = id);

  @Operation.delete('id')
  Future<Response> fell(@Bind.path('id') int id) async => Response.noContent();

  Tree _sample(int id, String name) => Tree.of(id, name, [Branch.of(2.5, 12)]);
}

class TreeNameController extends ResourceController {
  @Operation('PATCH', 'id')
  Future<Response> rename(@Bind.path('id') int id, @Bind.body() NewName name) async =>
      Response.ok({'id': id, 'name': name.name});
}

class SpotController extends ResourceController {
  @Operation.get('row', 'spot')
  Future<Response> show(@Bind.path('row') String row, @Bind.path('spot') int spot) async =>
      Response.ok({'row': row, 'spot': spot});

  @Operation('OPTIONS', 'row', 'spot')
  Future<Response> options() async => Response.noContent();
}
