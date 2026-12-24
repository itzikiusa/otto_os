import 'dart:io';

import 'package:dart_frog/dart_frog.dart';

Future<Response> onRequest(RequestContext context) async => switch (context.request.method) {
      HttpMethod.post => await _upload(context.request),
      _ => Response(statusCode: HttpStatus.methodNotAllowed),
    };

Future<Response> _upload(Request request) async {
  final form = await request.formData();
  final photo = form.files['photo'];
  if (photo == null) return Response(statusCode: HttpStatus.badRequest);
  return Response.json(body: {'name': photo.name, 'caption': form.fields['caption']});
}
