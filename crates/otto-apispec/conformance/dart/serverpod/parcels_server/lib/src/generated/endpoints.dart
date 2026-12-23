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
import 'package:parcels_server/src/generated/parcels/parcel.dart' as _ihrzr2ut;
import 'package:serverpod/serverpod.dart' as _is;
import '../parcels/parcel_endpoint.dart' as _i28me6jg;
import '../staff/staff_endpoint.dart' as _ig11nxnn;

class Endpoints extends _is.EndpointDispatch {
  @override
  void initializeEndpoints(_is.Server server) {
    initializeOwnEndpoints(server);
  }

  @override
  void initializeOwnEndpoints(_is.Server server) {
    var endpoints = <String, _is.Endpoint>{
      'parcel': _i28me6jg.ParcelEndpoint()..initialize(server, 'parcel', null),
      'staffRota': _ig11nxnn.StaffRotaEndpoint()
        ..initialize(server, 'staffRota', null),
    };
    connectors['parcel'] = _is.EndpointConnector(
      name: 'parcel',
      endpoint: endpoints['parcel']!,
      methodConnectors: {
        'list': _is.MethodConnector(
          name: 'list',
          params: {
            'page': _is.ParameterDescription(
              name: 'page',
              type: _is.getType<int>(),
              nullable: false,
            ),
            'name': _is.ParameterDescription(
              name: 'name',
              type: _is.getType<String?>(),
              nullable: true,
            ),
          },
          call: (_is.Session session, Map<String, dynamic> params) async =>
              (endpoints['parcel'] as _i28me6jg.ParcelEndpoint).list(
                session,
                page: params['page'],
                name: params['name'],
              ),
        ),
        'find': _is.MethodConnector(
          name: 'find',
          params: {
            'id': _is.ParameterDescription(
              name: 'id',
              type: _is.getType<int>(),
              nullable: false,
            ),
          },
          call: (_is.Session session, Map<String, dynamic> params) async =>
              (endpoints['parcel'] as _i28me6jg.ParcelEndpoint).find(
                session,
                params['id'],
              ),
        ),
        'send': _is.MethodConnector(
          name: 'send',
          params: {
            'parcel': _is.ParameterDescription(
              name: 'parcel',
              type: _is.getType<_ihrzr2ut.Parcel>(),
              nullable: false,
            ),
          },
          call: (_is.Session session, Map<String, dynamic> params) async =>
              (endpoints['parcel'] as _i28me6jg.ParcelEndpoint).send(
                session,
                params['parcel'],
              ),
        ),
        'rename': _is.MethodConnector(
          name: 'rename',
          params: {
            'id': _is.ParameterDescription(
              name: 'id',
              type: _is.getType<int>(),
              nullable: false,
            ),
            'name': _is.ParameterDescription(
              name: 'name',
              type: _is.getType<String>(),
              nullable: false,
            ),
          },
          call: (_is.Session session, Map<String, dynamic> params) async =>
              (endpoints['parcel'] as _i28me6jg.ParcelEndpoint).rename(
                session,
                params['id'],
                params['name'],
              ),
        ),
        'remove': _is.MethodConnector(
          name: 'remove',
          params: {
            'id': _is.ParameterDescription(
              name: 'id',
              type: _is.getType<int>(),
              nullable: false,
            ),
          },
          call: (_is.Session session, Map<String, dynamic> params) async =>
              (endpoints['parcel'] as _i28me6jg.ParcelEndpoint).remove(
                session,
                params['id'],
              ),
        ),
        'watch': _is.MethodStreamConnector(
          name: 'watch',
          params: {},
          streamParams: {},
          returnType: _is.MethodStreamReturnType.streamType,
          call:
              (
                _is.Session session,
                Map<String, dynamic> params,
                Map<String, Stream> streamParams,
              ) => (endpoints['parcel'] as _i28me6jg.ParcelEndpoint).watch(
                session,
              ),
        ),
      },
    );
    connectors['staffRota'] = _is.EndpointConnector(
      name: 'staffRota',
      endpoint: endpoints['staffRota']!,
      methodConnectors: {
        'hours': _is.MethodConnector(
          name: 'hours',
          params: {},
          call: (_is.Session session, Map<String, dynamic> params) async =>
              (endpoints['staffRota'] as _ig11nxnn.StaffRotaEndpoint).hours(
                session,
              ),
        ),
        'whoami': _is.MethodConnector(
          name: 'whoami',
          params: {},
          call: (_is.Session session, Map<String, dynamic> params) async =>
              (endpoints['staffRota'] as _ig11nxnn.StaffRotaEndpoint).whoami(
                session,
              ),
        ),
      },
    );
  }
}
