import 'dart:io';

import 'package:dart_frog/dart_frog.dart';
import 'package:marina/boat.dart';

Response onRequest(RequestContext context) => switch (context.request.method) {
      HttpMethod.get => Response.json(body: {'skipper': context.read<Skipper>().name, 'hours': 8}),
      _ => Response(statusCode: HttpStatus.methodNotAllowed),
    };
