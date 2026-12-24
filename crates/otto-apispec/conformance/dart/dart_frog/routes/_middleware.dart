import 'package:dart_frog/dart_frog.dart';
import 'package:marina/boat.dart';

final _store = BoatStore();

Handler middleware(Handler handler) => handler.use(provider<BoatStore>((_) => _store));
