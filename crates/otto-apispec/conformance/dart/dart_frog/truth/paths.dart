import 'dart:convert';
import 'dart:io';

import 'package:dart_frog_gen/dart_frog_gen.dart';

/// The endpoints the framework's own generator finds in the routes folder.
void main() {
  final endpoints = buildRouteConfiguration(Directory.current).endpoints;
  File('endpoints.json').writeAsStringSync(jsonEncode([
    for (final MapEntry(:key, :value) in endpoints.entries)
      value.single.wildcard ? '$key/<${value.single.params.last}|.*>' : key,
  ]));
}
