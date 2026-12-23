from rest_framework import serializers

from .models import Author, Book, Review


class AuthorSerializer(serializers.ModelSerializer):
    class Meta:
        model = Author
        fields = "__all__"


class BookSerializer(serializers.ModelSerializer):
    author_name = serializers.CharField(source="author.name", read_only=True)
    label = serializers.SerializerMethodField()

    class Meta:
        model = Book
        fields = ["id", "title", "slug", "kind", "pages", "price", "published", "added_at", "on_loan", "author", "author_name", "label"]
        read_only_fields = ["on_loan"]
        extra_kwargs = {"slug": {"required": False}}

    def get_label(self, obj) -> str:
        return f"{obj.id} {obj.title}"


class BookDetailSerializer(BookSerializer):
    author = AuthorSerializer(read_only=True)

    class Meta(BookSerializer.Meta):
        fields = [*BookSerializer.Meta.fields, "reviews"]


class ReviewSerializer(serializers.ModelSerializer):
    class Meta:
        model = Review
        exclude = ["book"]


class LendSerializer(serializers.Serializer):
    member = serializers.IntegerField()
    days = serializers.IntegerField(default=14, min_value=1, max_value=60)
    note = serializers.CharField(required=False, allow_blank=True, allow_null=True)
    condition = serializers.ChoiceField(choices=["new", "used"])
    tags = serializers.ListField(child=serializers.CharField(), required=False)
    pin = serializers.CharField(write_only=True)
