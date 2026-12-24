import 'package:angel3_framework/angel3_framework.dart';

@Expose('/tanks')
class TankController extends Controller {
  @Expose('/')
  List<Map<String, dynamic>> all() => [
        {'id': 1, 'litres': 80.5}
      ];

  @Expose('/int:id', method: 'DELETE')
  void drain(RequestContext req, ResponseContext res) {
    res.statusCode = 204;
  }

  @Expose('/search')
  Map<String, dynamic> search(@Query('litres') String litres, @Header('X-Trace-Id', required: false) String? trace) =>
      {'litres': litres, 'trace': trace};

  /// GET /tanks/water_level/:tank, a path the framework makes of the name and the parameters.
  Map<String, dynamic> getWaterLevel(String tank) => {'tank': tank, 'level': 0.5};

  /// POST /tanks/clean, because the name starts with the method.
  Map<String, dynamic> postClean() => {'clean': true};

  @noExpose
  int total() => 4;
}
