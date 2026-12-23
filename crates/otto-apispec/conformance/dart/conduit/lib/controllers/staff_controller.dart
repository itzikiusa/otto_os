import 'package:conduit_core/conduit_core.dart';

class StaffController extends ResourceController {
  @Operation.get()
  Future<Response> rota() async => Response.ok([
        {'driver': 'Bo', 'hours': 8},
      ]);

  /// Answers /staff/:name and /staff/:name/shifts, because both carry the same path variable.
  @Operation.delete('name')
  Future<Response> dismiss(@Bind.path('name') String name) async => Response.noContent();
}

class SideController extends ResourceController {
  @Operation.get()
  Future<Response> show() async => Response.noContent();
}

class HookController extends ResourceController {
  @Operation.post()
  Future<Response> delivered() async => Response.noContent();
}
