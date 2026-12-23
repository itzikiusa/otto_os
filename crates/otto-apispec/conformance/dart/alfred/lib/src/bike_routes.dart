import 'dart:io';

import 'package:alfred/alfred.dart';

import 'bike.dart';

final _sample = Bike(id: 1, name: 'Swift', wheels: [Wheel(28.5, true)]);

/// The routes of the bikes, below the prefix the caller chose.
void registerBikes(NestedRoute bikes) {
  bikes.get('', _list);
  bikes.post('', _create);
  bikes.get('/:id:int', _show);
  bikes.put('/:id:int', _replace);
  bikes.delete('/:id:int', (req, res) => res..statusCode = HttpStatus.noContent..close());
  bikes.patch('/:id:int/name', (req, res) async {
    final body = await req.bodyAsJsonMap;
    return {'id': req.params['id'], 'name': body['name'] as String};
  });
}

dynamic _list(HttpRequest req, HttpResponse res) {
  final page = int.tryParse(req.uri.queryParameters['page'] ?? '') ?? 1;
  final name = req.uri.queryParameters['name'] ?? _sample.name;
  final trace = req.headers.value('X-Trace-Id') ?? '';
  return [Bike(id: page, name: '$name$trace', wheels: _sample.wheels).toJson()];
}

Future<dynamic> _create(HttpRequest req, HttpResponse res) async {
  final bike = Bike.fromJson(await req.bodyAsJsonMap);
  res.statusCode = HttpStatus.created;
  return bike.toJson();
}

dynamic _show(HttpRequest req, HttpResponse res) {
  if (req.params['id'] == 0) throw AlfredException(404, {'message': 'no such bike'});
  return _sample.toJson();
}

Future<dynamic> _replace(HttpRequest req, HttpResponse res) async {
  final bike = Bike.fromJson(await req.bodyAsJsonMap);
  return Bike(id: req.params['id'] as int, name: bike.name, wheels: bike.wheels, soldOn: bike.soldOn).toJson();
}
