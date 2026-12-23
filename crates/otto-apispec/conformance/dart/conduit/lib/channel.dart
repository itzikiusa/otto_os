import 'dart:async';
import 'dart:io';

import 'package:conduit_core/conduit_core.dart';

import 'controllers/staff_controller.dart';
import 'controllers/tree_controller.dart';
import 'login.dart';

class OrchardChannel extends ApplicationChannel {
  final login = TokenLogin();

  @override
  Controller get entryPoint {
    final router = Router();

    router.route('/').linkFunction((request) async => Response.ok('orchard')..contentType = ContentType.text);

    router.route('/api/v1/trees/[:id]').link(() => TreeController());
    router.route('/api/v1/trees/:id/name').link(() => TreeNameController());
    router.route('/api/v1/rows/:row/trees/:spot([0-9]+)').link(() => SpotController());

    router.route('/staff/[:name/[shifts]]').link(() => Authorizer.bearer(login))!.link(() => StaffController());

    router.route('/ping').linkFunction((request) => Response.noContent());
    router
        .route('/stamped')
        .linkFunction((request) => request..addResponseModifier((r) => r.headers['x-stamp'] = '1'))!
        .linkFunction((request) => Response.ok({'stamp': 1}));

    router.route('/files/*').link(() => FileController('public/'));
    router.route('/live').linkFunction((request) async {
      final socket = await WebSocketTransformer.upgrade(request.raw);
      socket.listen(socket.add);
      return null;
    });

    for (final side in ['east', 'west']) {
      router.route('/sides/$side').link(() => SideController());
    }
    router.route(Platform.environment['APP_HOOK_PATH']!).link(() => HookController());
    return router;
  }
}
