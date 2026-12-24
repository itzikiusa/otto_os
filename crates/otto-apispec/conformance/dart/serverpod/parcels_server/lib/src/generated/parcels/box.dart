/* AUTOMATICALLY GENERATED CODE DO NOT MODIFY */
/*   To generate run: "serverpod generate"    */

// ignore_for_file: implementation_imports
// ignore_for_file: library_private_types_in_public_api
// ignore_for_file: non_constant_identifier_names
// ignore_for_file: public_member_api_docs
// ignore_for_file: type_literal_in_constant_pattern
// ignore_for_file: use_super_parameters
// ignore_for_file: invalid_use_of_internal_member

// ignore_for_file: no_leading_underscores_for_library_prefixes
import 'package:serverpod/serverpod.dart' as _is;

abstract class Box implements _is.SerializableModel, _is.ProtocolSerialization {
  Box._({required this.colour, required this.weight});

  factory Box({required String colour, required double weight}) = _BoxImpl;

  factory Box.fromJson(Map<String, dynamic> jsonSerialization) {
    return Box(
      colour: jsonSerialization['colour'] as String,
      weight: (jsonSerialization['weight'] as num).toDouble(),
    );
  }

  String colour;

  double weight;

  /// Returns a shallow copy of this [Box]
  /// with some or all fields replaced by the given arguments.
  @_is.useResult
  Box copyWith({String? colour, double? weight});
  @override
  Map<String, dynamic> toJson() {
    return {'__className__': 'Box', 'colour': colour, 'weight': weight};
  }

  @override
  Map<String, dynamic> toJsonForProtocol() {
    return {'__className__': 'Box', 'colour': colour, 'weight': weight};
  }

  @override
  String toString() {
    return _is.SerializationManager.encode(this);
  }
}

class _BoxImpl extends Box {
  _BoxImpl({required String colour, required double weight})
    : super._(colour: colour, weight: weight);

  /// Returns a shallow copy of this [Box]
  /// with some or all fields replaced by the given arguments.
  @_is.useResult
  @override
  Box copyWith({String? colour, double? weight}) {
    return Box(colour: colour ?? this.colour, weight: weight ?? this.weight);
  }
}
