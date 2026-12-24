class Sail {
  const Sail({required this.colour, required this.area});

  factory Sail.fromJson(Map<String, dynamic> json) =>
      Sail(colour: json['colour'] as String, area: (json['area'] as num).toDouble());

  final String colour;
  final double area;

  Map<String, dynamic> toJson() => {'colour': colour, 'area': area};
}

class Boat {
  const Boat({required this.id, required this.name, required this.sails, this.length});

  factory Boat.fromJson(Map<String, dynamic> json) => Boat(
        id: json['id'] as int,
        name: json['name'] as String,
        sails: (json['sails'] as List<dynamic>).map((e) => Sail.fromJson(e as Map<String, dynamic>)).toList(),
        length: json['length'] as int?,
      );

  final int id;
  final String name;
  final List<Sail> sails;
  final int? length;

  Map<String, dynamic> toJson() => {
        'id': id,
        'name': name,
        'sails': sails.map((e) => e.toJson()).toList(),
        'length': length,
      };
}

class BoatStore {
  Boat find(int id, {String name = 'Pearl'}) =>
      Boat(id: id, name: name, sails: const [Sail(colour: 'white', area: 12.5)]);
}

class Skipper {
  const Skipper(this.name);

  final String name;
}
