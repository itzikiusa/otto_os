import 'dart:async';

import 'package:conduit_core/conduit_core.dart';

class TokenLogin with AuthValidator {
  @override
  FutureOr<Authorization?> validate<T>(AuthorizationParser<T> parser, T data, {List<AuthScope>? requiredScope}) =>
      data == 'letmein' ? Authorization('orchard', 1, this) : null;
}
