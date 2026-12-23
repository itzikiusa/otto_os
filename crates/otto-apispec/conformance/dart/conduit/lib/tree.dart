import 'package:conduit_core/conduit_core.dart';

class Branch extends Serializable {
  Branch();

  Branch.of(this.height, this.apples);

  double height = 0;
  int apples = 0;

  @override
  Map<String, dynamic> asMap() => {'height': height, 'apples': apples};

  @override
  void readFromMap(Map<String, dynamic> object) {
    height = (object['height'] as num).toDouble();
    apples = object['apples'] as int;
  }
}

class Tree extends Serializable {
  Tree();

  Tree.of(this.id, this.name, this.branches);

  int id = 0;
  String name = '';
  List<Branch> branches = [];
  DateTime? planted;

  @override
  Map<String, dynamic> asMap() => {
        'id': id,
        'name': name,
        'branches': [for (final branch in branches) branch.asMap()],
        'planted': planted?.toIso8601String(),
      };

  @override
  void readFromMap(Map<String, dynamic> object) {
    id = object['id'] as int;
    name = object['name'] as String;
    branches = [for (final branch in object['branches'] as List) Branch()..readFromMap(branch as Map<String, dynamic>)];
    planted = object['planted'] == null ? null : DateTime.parse(object['planted'] as String);
  }
}

class NewName extends Serializable {
  late String name;

  @override
  Map<String, dynamic> asMap() => {'name': name};

  @override
  void readFromMap(Map<String, dynamic> object) => name = object['name'] as String;
}
