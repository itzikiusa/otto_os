import 'dart:io';

import 'package:conduit_core/conduit_core.dart';
import 'package:orchard/channel.dart';

Future<void> main() async {
  final app = Application<OrchardChannel>()
    ..options.address = InternetAddress.loopbackIPv4
    ..options.port = int.parse(Platform.environment['PORT'] ?? '8888');
  await app.startOnCurrentIsolate();
}
