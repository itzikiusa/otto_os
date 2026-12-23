import 'dart:io';

import 'package:dart_frog/dart_frog.dart';
import 'package:marina/boat.dart';

Response onRequest(RequestContext context) {
  if (context.request.method != HttpMethod.get) {
    return Response(statusCode: HttpStatus.methodNotAllowed);
  }
  final params = context.request.uri.queryParameters;
  final trace = context.request.headers['X-Trace-Id'] ?? '';
  final page = int.tryParse(params['page'] ?? '') ?? 1;
  final name = params['name'] ?? 'Pearl';
  return Response.json(body: [context.read<BoatStore>().find(page, name: '$name$trace')]);
}
