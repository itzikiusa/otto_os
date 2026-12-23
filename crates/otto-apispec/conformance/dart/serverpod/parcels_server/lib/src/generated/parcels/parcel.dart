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
import 'package:parcels_server/src/generated/protocol.dart' as _itzbecsr;
import 'package:serverpod/serverpod.dart' as _is;
import '../parcels/box.dart' as _iy83mvy3;
import '../parcels/parcel_kind.dart' as _ic6k6mbb;

abstract class Parcel
    implements _is.SerializableModel, _is.ProtocolSerialization {
  Parcel._({
    required this.id,
    required this.name,
    required this.kind,
    required this.boxes,
    this.sentOn,
  });

  factory Parcel({
    required int id,
    required String name,
    required _ic6k6mbb.ParcelKind kind,
    required List<_iy83mvy3.Box> boxes,
    DateTime? sentOn,
  }) = _ParcelImpl;

  factory Parcel.fromJson(Map<String, dynamic> jsonSerialization) {
    return Parcel(
      id: jsonSerialization['id'] as int,
      name: jsonSerialization['name'] as String,
      kind: _ic6k6mbb.ParcelKind.fromJson(
        (jsonSerialization['kind'] as String),
      ),
      boxes: _itzbecsr.Protocol().deserialize<List<_iy83mvy3.Box>>(
        jsonSerialization['boxes'],
      ),
      sentOn: jsonSerialization['sentOn'] == null
          ? null
          : _is.DateTimeJsonExtension.fromJson(jsonSerialization['sentOn']),
    );
  }

  int id;

  String name;

  _ic6k6mbb.ParcelKind kind;

  List<_iy83mvy3.Box> boxes;

  DateTime? sentOn;

  /// Returns a shallow copy of this [Parcel]
  /// with some or all fields replaced by the given arguments.
  @_is.useResult
  Parcel copyWith({
    int? id,
    String? name,
    _ic6k6mbb.ParcelKind? kind,
    List<_iy83mvy3.Box>? boxes,
    DateTime? sentOn = const _is.$UndefinedDateTime(),
  });
  @override
  Map<String, dynamic> toJson() {
    return {
      '__className__': 'Parcel',
      'id': id,
      'name': name,
      'kind': kind.toJson(),
      'boxes': boxes.toJson(valueToJson: (v) => v.toJson()),
      if (sentOn != null) 'sentOn': sentOn?.toJson(),
    };
  }

  @override
  Map<String, dynamic> toJsonForProtocol() {
    return {
      '__className__': 'Parcel',
      'id': id,
      'name': name,
      'kind': kind.toJson(),
      'boxes': boxes.toJson(valueToJson: (v) => v.toJsonForProtocol()),
      if (sentOn != null) 'sentOn': sentOn?.toJson(),
    };
  }

  @override
  String toString() {
    return _is.SerializationManager.encode(this);
  }
}

class _ParcelImpl extends Parcel {
  _ParcelImpl({
    required int id,
    required String name,
    required _ic6k6mbb.ParcelKind kind,
    required List<_iy83mvy3.Box> boxes,
    DateTime? sentOn,
  }) : super._(id: id, name: name, kind: kind, boxes: boxes, sentOn: sentOn);

  /// Returns a shallow copy of this [Parcel]
  /// with some or all fields replaced by the given arguments.
  @_is.useResult
  @override
  Parcel copyWith({
    int? id,
    String? name,
    _ic6k6mbb.ParcelKind? kind,
    List<_iy83mvy3.Box>? boxes,
    DateTime? sentOn = const _is.$UndefinedDateTime(),
  }) {
    return Parcel(
      id: id ?? this.id,
      name: name ?? this.name,
      kind: kind ?? this.kind,
      boxes: boxes ?? this.boxes.map((e0) => e0.copyWith()).toList(),
      sentOn: sentOn is _is.UndefinedSentinel ? this.sentOn : sentOn,
    );
  }
}
