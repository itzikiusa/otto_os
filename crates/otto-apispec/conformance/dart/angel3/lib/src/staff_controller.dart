import 'package:angel3_framework/angel3_framework.dart';

bool _login(RequestContext req, ResponseContext res) {
  if (req.headers?.value('authorization') != 'Bearer letmein') {
    throw AngelHttpException.notAuthenticated();
  }
  return true;
}

@Expose('/staff', middleware: [_login])
class StaffController extends Controller {
  @Expose('/rota')
  List<Map<String, dynamic>> rota() => [
        {'driver': 'Bo', 'hours': 8}
      ];

  @Expose('/people/:name', method: 'DELETE')
  void dismiss(RequestContext req, ResponseContext res) {
    res.statusCode = 204;
  }
}
