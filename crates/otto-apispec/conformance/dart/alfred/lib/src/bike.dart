class Wheel {
  Wheel(this.inches, this.spoked);

  final double inches;
  final bool spoked;

  Map<String, dynamic> toJson() => {'inches': inches, 'spoked': spoked};
}

class Bike {
  Bike({required this.id, required this.name, required this.wheels, this.soldOn});

  factory Bike.fromJson(Map<String, dynamic> json) => Bike(
        id: json['id'] as int,
        name: json['name'] as String,
        wheels: [
          for (final wheel in json['wheels'] as List)
            Wheel((wheel['inches'] as num).toDouble(), wheel['spoked'] as bool),
        ],
        soldOn: json['sold_on'] == null ? null : DateTime.parse(json['sold_on'] as String),
      );

  final int id;
  final String name;
  final List<Wheel> wheels;
  final DateTime? soldOn;

  Map<String, dynamic> toJson() => {
        'id': id,
        'name': name,
        'wheels': [for (final wheel in wheels) wheel.toJson()],
        'sold_on': soldOn?.toIso8601String(),
      };
}
