import 'package:dart_frog/dart_frog.dart';

Response onRequest(RequestContext context, String pier, String berth) => Response(body: '$pier/$berth');
