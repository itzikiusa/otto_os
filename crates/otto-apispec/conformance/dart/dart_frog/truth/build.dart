import 'dart:io';

import 'package:dart_frog_cli/src/command_runner.dart';

/// The build command of the framework's command line tool.
Future<void> main(List<String> args) async => exit(await DartFrogCommandRunner().run(args));
