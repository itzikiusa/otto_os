import 'dart:io';

import 'package:dart_frog/dart_frog.dart';
import 'package:marina/boat.dart';

Future<Response> onRequest(RequestContext context, String id) async {
  final number = int.tryParse(id);
  if (number == null) return Response(statusCode: HttpStatus.badRequest);
  return switch (context.request.method) {
    HttpMethod.get => _show(context, number),
    HttpMethod.put => _replace(context, number),
    HttpMethod.delete => Response(statusCode: HttpStatus.noContent),
    _ => Response(statusCode: HttpStatus.methodNotAllowed),
  };
}

Response _show(RequestContext context, int id) {
  if (id == 0) return Response.json(statusCode: HttpStatus.notFound, body: {'message': 'no such boat'});
  return Response.json(body: context.read<BoatStore>().find(id));
}

Future<Response> _replace(RequestContext context, int id) async {
  final boat = Boat.fromJson(await context.request.json() as Map<String, dynamic>);
  return Response.json(body: Boat(id: id, name: boat.name, sails: boat.sails, length: boat.length));
}
