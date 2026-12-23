import 'package:quarry/app.dart';
import 'package:shelf/shelf_io.dart' as io;

Future<void> main() async {
  await io.serve(buildHandler(), '127.0.0.1', 0);
}
