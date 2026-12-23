class Fin {
  const Fin(this.colour, this.length);

  Fin.fromJson(Map<String, dynamic> json) : this(json['colour'] as String, (json['length'] as num).toDouble());

  final String colour;
  final double length;

  Map<String, dynamic> toJson() => {'colour': colour, 'length': length};
}

class Fish {
  Fish({required this.id, required this.name, required this.fins, this.caught});

  factory Fish.fromJson(Map<String, dynamic> json) => Fish(
        id: json['id'] as int,
        name: json['name'] as String,
        fins: [for (final fin in json['fins'] as List) Fin.fromJson(Map<String, dynamic>.from(fin as Map))],
        caught: json['caught'] == null ? null : DateTime.parse(json['caught'] as String),
      );

  final int id;
  final String name;
  final List<Fin> fins;
  final DateTime? caught;

  Map<String, dynamic> toJson() => {
        'id': id,
        'name': name,
        'fins': [for (final fin in fins) fin.toJson()],
        'caught': caught?.toIso8601String(),
      };
}
