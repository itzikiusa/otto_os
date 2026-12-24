/* AUTOMATICALLY GENERATED CODE DO NOT MODIFY */
/*   To generate run: "serverpod generate"    */

// ignore_for_file: implementation_imports
// ignore_for_file: library_private_types_in_public_api
// ignore_for_file: non_constant_identifier_names
// ignore_for_file: public_member_api_docs
// ignore_for_file: type_literal_in_constant_pattern
// ignore_for_file: use_super_parameters
// ignore_for_file: invalid_use_of_internal_member
// ignore_for_file: dead_code, unnecessary_type_check

// ignore_for_file: no_leading_underscores_for_library_prefixes
import 'package:parcels_server/src/generated/parcels/parcel.dart' as _ihrzr2ut;
import 'package:serverpod/protocol.dart' as _isp;
import 'package:serverpod/serverpod.dart' as _is;
import 'parcels/box.dart' as _ia4rbppo;
import 'parcels/parcel.dart' as _ifgilvpt;
import 'parcels/parcel_kind.dart' as _iedrwrzt;
export 'parcels/box.dart';
export 'parcels/parcel.dart';
export 'parcels/parcel_kind.dart';

class Protocol extends _is.DatabaseSerializationManager
    implements _is.DatabaseProtocolDeserializationProvider {
  Protocol._();

  factory Protocol() => _instance;

  static final Protocol _instance = Protocol._();

  @override
  _is.ProtocolDeserialization get deserializationMetadata =>
      _is.ProtocolDeserialization.cached(
        this,
        types: const [
          _is.getType<_ia4rbppo.Box>,
          _is.getType<_ifgilvpt.Parcel>,
          _is.getType<_iedrwrzt.ParcelKind>,
          _is.getType<_ia4rbppo.Box?>,
          _is.getType<_ifgilvpt.Parcel?>,
          _is.getType<_iedrwrzt.ParcelKind?>,
          _is.getType<List<_ia4rbppo.Box>>,
          _is.getType<List<_ihrzr2ut.Parcel>>,
          _is.getType<Map<String, int>>,
        ],
        modules: const [_isp.Protocol.new],
        classNames: const ['Box', 'Parcel', 'ParcelKind'],
      );

  static List<_isp.TableDefinition> get targetTableDefinitions => [
    ..._ownTableDefinitions,
    ..._isp.Protocol.targetTableDefinitions,
  ];

  static List<_isp.TableDefinition> get _ownTableDefinitions => [];

  static String? getClassNameFromObjectJson(dynamic data) =>
      _is.ProtocolDeserialization.readClassName(data);

  @override
  T deserialize<T>(dynamic data, [Type? t]) {
    t ??= T;
    final rawDataClassName = _is.ProtocolDeserialization.readClassName(data);
    final dataClassName = rawDataClassName;
    if (dataClassName != null && dataClassName != getClassNameForType(t)) {
      try {
        return deserializeByClassName({
          'className': dataClassName,
          'data': data,
        });
      } on _is.DeserializationClassNameNotFoundException catch (_) {
        // If the className is not recognized (e.g., older client receiving
        // data with a new subtype), fall back to deserializing without the
        // className, using the expected type T.
      }
    }

    if (t == _ia4rbppo.Box) {
      return _ia4rbppo.Box.fromJson(data) as T;
    }
    if (t == _ifgilvpt.Parcel) {
      return _ifgilvpt.Parcel.fromJson(data) as T;
    }
    if (t == _iedrwrzt.ParcelKind) {
      return _iedrwrzt.ParcelKind.fromJson(data) as T;
    }
    if (t == _is.getType<_ia4rbppo.Box?>()) {
      return (data != null ? _ia4rbppo.Box.fromJson(data) : null) as T;
    }
    if (t == _is.getType<_ifgilvpt.Parcel?>()) {
      return (data != null ? _ifgilvpt.Parcel.fromJson(data) : null) as T;
    }
    if (t == _is.getType<_iedrwrzt.ParcelKind?>()) {
      return (data != null ? _iedrwrzt.ParcelKind.fromJson(data) : null) as T;
    }
    if (t == List<_ia4rbppo.Box>) {
      return (data as List).map((e) => deserialize<_ia4rbppo.Box>(e)).toList()
          as T;
    }
    if (t == List<_ihrzr2ut.Parcel>) {
      return (data as List)
              .map((e) => deserialize<_ihrzr2ut.Parcel>(e))
              .toList()
          as T;
    }
    if (t == Map<String, int>) {
      return (data as Map).map(
            (k, v) => MapEntry(deserialize<String>(k), deserialize<int>(v)),
          )
          as T;
    }
    final modules = deserializationMetadata.modulesForDeserialization(
      t,
      className: rawDataClassName,
    );
    for (final module in modules) {
      try {
        return module.deserialize<T>(data, t);
      } on _is.DeserializationTypeNotFoundException catch (_) {}
    }

    return super.deserialize<T>(data, t);
  }

  static String? getClassNameForType(Type type) {
    return switch (type) {
      _ia4rbppo.Box => 'Box',
      _ifgilvpt.Parcel => 'Parcel',
      _iedrwrzt.ParcelKind => 'ParcelKind',
      _ => null,
    };
  }

  @override
  String? getClassNameForObject(Object? data) {
    String? className = super.getClassNameForObject(data);
    if (className != null) return className;

    if (data is Map<String, dynamic> && data['__className__'] is String) {
      return (data['__className__'] as String).replaceFirst('parcels.', '');
    }

    switch (data) {
      case _ia4rbppo.Box():
        return 'Box';
      case _ifgilvpt.Parcel():
        return 'Parcel';
      case _iedrwrzt.ParcelKind():
        return 'ParcelKind';
    }
    className = _isp.Protocol().getClassNameForObject(data);
    if (className != null) {
      return className.contains('.') ? className : 'serverpod.$className';
    }
    return null;
  }

  @override
  dynamic deserializeByClassName(Map<String, dynamic> data) {
    var dataClassName = data['className'];
    if (dataClassName is! String) {
      return super.deserializeByClassName(data);
    }
    if (dataClassName == 'Box') {
      return deserialize<_ia4rbppo.Box>(data['data']);
    }
    if (dataClassName == 'Parcel') {
      return deserialize<_ifgilvpt.Parcel>(data['data']);
    }
    if (dataClassName == 'ParcelKind') {
      return deserialize<_iedrwrzt.ParcelKind>(data['data']);
    }
    if (dataClassName.startsWith('serverpod.')) {
      return _isp.Protocol().deserializeByClassName({
        ...data,
        'className': dataClassName.substring(10),
      });
    }
    return super.deserializeByClassName(data);
  }

  @override
  _is.Table? getTableForType(Type t) {
    {
      var table = _isp.Protocol().getTableForType(t);
      if (table != null) {
        return table;
      }
    }
    return null;
  }

  @override
  List<_isp.TableDefinition> getTargetTableDefinitions() =>
      targetTableDefinitions;

  @override
  List<_isp.TableDefinition> getOwnTableDefinitions() => _ownTableDefinitions;

  @override
  String getModuleName() => 'parcels';

  /// Maps any `Record`s known to this [Protocol] to their JSON representation
  ///
  /// Throws in case the record type is not known.
  ///
  /// This method will return `null` (only) for `null` inputs.
  Map<String, dynamic>? mapRecordToJson(Record? record) {
    if (record == null) {
      return null;
    }
    try {
      return _isp.Protocol().mapRecordToJson(record);
    } catch (_) {}
    throw Exception('Unsupported record type ${record.runtimeType}');
  }
}
