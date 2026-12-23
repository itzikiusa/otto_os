import 'package:serverpod/serverpod.dart';

import '../generated/protocol.dart';

/// Called as /parcel/<method>.
class ParcelEndpoint extends Endpoint {
  Future<List<Parcel>> list(Session session, {int page = 1, String? name}) async => [_sample(page, name ?? 'Books')];

  Future<Parcel?> find(Session session, int id) async => id == 0 ? null : _sample(id, 'Books');

  Future<Parcel> send(Session session, Parcel parcel) async => parcel;

  Future<String> rename(Session session, int id, String name) async => '$id: $name';

  Future<void> remove(Session session, int id) async {}

  /// Only over the WebSocket of the framework, so no route.
  Stream<Parcel> watch(Session session) async* {
    yield _sample(1, 'Books');
  }

  Parcel _sample(int id, String name) =>
      Parcel(id: id, name: name, kind: ParcelKind.crate, boxes: [Box(colour: 'brown', weight: 2.5)]);
}
