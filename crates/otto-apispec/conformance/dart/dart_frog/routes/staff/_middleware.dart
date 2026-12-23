import 'package:dart_frog/dart_frog.dart';
import 'package:dart_frog_auth/dart_frog_auth.dart';
import 'package:marina/boat.dart';

Handler middleware(Handler handler) => handler.use(
      bearerAuthentication<Skipper>(
        authenticator: (context, token) async => token == 'letmein' ? const Skipper('Bo') : null,
      ),
    );
