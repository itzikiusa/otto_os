import 'package:shelf/shelf.dart';

Middleware requireToken() {
  return (Handler inner) {
    return (Request request) {
      if (request.headers['authorization'] != 'Bearer letmein') {
        return Response(401, headers: {'www-authenticate': 'Bearer'});
      }
      return inner(request);
    };
  };
}
