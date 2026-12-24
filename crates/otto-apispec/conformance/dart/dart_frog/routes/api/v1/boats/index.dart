import 'dart:async';
import 'dart:io';

import 'package:dart_frog/dart_frog.dart';
import 'package:marina/boat.dart';

FutureOr<Response> onRequest(RequestContext context) async {
  switch (context.request.method) {
    case HttpMethod.get:
      return _get(context);
    case HttpMethod.post:
      return _post(context);
    case HttpMethod.delete:
    case HttpMethod.head:
    case HttpMethod.options:
    case HttpMethod.patch:
    case HttpMethod.put:
      return Response(statusCode: HttpStatus.methodNotAllowed);
  }
}

Response _get(RequestContext context) => Response.json(body: [context.read<BoatStore>().find(1)]);

Future<Response> _post(RequestContext context) async {
  final boat = Boat.fromJson(await context.request.json() as Map<String, dynamic>);
  return Response.json(statusCode: HttpStatus.created, body: boat);
}
