import 'dart:convert';

import 'package:shelf/shelf.dart';
import 'package:shelf_router/shelf_router.dart';

class Truck {
  Truck(this.plate, {this.tonnes = 10});

  factory Truck.fromJson(Map<String, dynamic> json) => Truck(json['plate'] as String, tonnes: json['tonnes'] as int? ?? 10);

  final String plate;
  final int tonnes;

  Map<String, dynamic> toJson() => {'plate': plate, 'tonnes': tonnes};
}

Router trucksRouter() {
  final router = Router();
  router.get('/', (Request request) {
    final minimum = request.url.queryParameters['minTonnes'];
    return Response.ok(jsonEncode([Truck('A1', tonnes: int.tryParse(minimum ?? '') ?? 1)]), headers: {'content-type': 'application/json'});
  });
  router.post('/', (Request request) async {
    final truck = Truck.fromJson(jsonDecode(await request.readAsString()) as Map<String, dynamic>);
    return Response(201, body: jsonEncode(truck), headers: {'content-type': 'application/json'});
  });
  router.get('/<plate>', (Request request, String plate) => Response.ok(jsonEncode(Truck(plate))));
  return router;
}
