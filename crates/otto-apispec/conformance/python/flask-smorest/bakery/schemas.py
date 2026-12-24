import marshmallow as ma
from flask_smorest.fields import Upload


class StepSchema(ma.Schema):
    order = ma.fields.Integer(required=True)
    text = ma.fields.String(required=True)


class RecipeSchema(ma.Schema):
    class Meta:
        ordered = True

    id = ma.fields.Integer(dump_only=True)
    name = ma.fields.String(required=True, validate=ma.validate.Length(min=1, max=80))
    kind = ma.fields.String(load_default="bread", validate=ma.validate.OneOf(["bread", "cake"]))
    weight = ma.fields.Float(allow_none=True)
    vegan = ma.fields.Boolean()
    baked_on = ma.fields.Date(data_key="bakedOn")
    author = ma.fields.UUID()
    secret = ma.fields.String(load_only=True)
    steps = ma.fields.List(ma.fields.Nested(StepSchema))
    notes = ma.fields.Dict(keys=ma.fields.String(), values=ma.fields.String())


class RecipeQuerySchema(ma.Schema):
    name = ma.fields.String()
    vegan = ma.fields.Boolean(metadata={"description": "Without animal products"})
    order_by = ma.fields.String(validate=ma.validate.OneOf(["name", "weight"]))


class TraceSchema(ma.Schema):
    class Meta:
        unknown = ma.EXCLUDE

    trace = ma.fields.String(data_key="X-Trace-Id")


class ThemeSchema(ma.Schema):
    class Meta:
        unknown = ma.EXCLUDE

    theme = ma.fields.String()


class OrderSchema(ma.Schema):
    guest = ma.fields.String(required=True)
    pieces = ma.fields.Integer(required=True)


class PictureSchema(ma.Schema):
    picture = Upload(required=True)


class OvenSchema(ma.Schema):
    number = ma.fields.Integer()
    heat = ma.fields.Integer()
