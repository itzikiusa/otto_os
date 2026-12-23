import 'dart:async';

import 'package:serverpod/serverpod.dart';

/// Answers GET, which is what a route takes when it names no methods.
class DepotRoute extends Route {
  @override
  FutureOr<Result> handleCall(Session session, Request request) =>
      Response.ok(body: Body.fromString('[{"depot":"north","doors":4}]', mimeType: MimeType.json));
}

class DepotDoorRoute extends Route {
  DepotDoorRoute() : super(methods: {Method.put, Method.delete});

  @override
  FutureOr<Result> handleCall(Session session, Request request) => Response.noContent();
}

class HookRoute extends Route {
  HookRoute() : super(methods: {Method.post});

  @override
  FutureOr<Result> handleCall(Session session, Request request) => Response.noContent();
}
