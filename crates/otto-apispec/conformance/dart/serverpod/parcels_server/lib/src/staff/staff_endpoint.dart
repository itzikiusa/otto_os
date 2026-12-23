import 'package:serverpod/serverpod.dart';

/// The methods every endpoint behind the login shares.
abstract class GuardedEndpoint extends Endpoint {
  @override
  bool get requireLogin => true;

  Future<String> whoami(Session session) async => session.authenticated!.userIdentifier;
}

class StaffRotaEndpoint extends GuardedEndpoint {
  Future<Map<String, int>> hours(Session session) async => {'Bo': 8};

  @doNotGenerate
  Future<int> total(Session session) async => 8;
}
