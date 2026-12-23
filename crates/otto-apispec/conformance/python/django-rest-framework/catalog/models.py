from django.db import models


class Author(models.Model):
    name = models.CharField(max_length=80)
    country = models.CharField(max_length=2, blank=True)


class Book(models.Model):
    class Kind(models.TextChoices):
        NOVEL = "novel", "Novel"
        ATLAS = "atlas", "Atlas"

    title = models.CharField(max_length=200, help_text="As printed on the cover")
    slug = models.SlugField(unique=True)
    kind = models.CharField(max_length=10, choices=Kind.choices, default=Kind.NOVEL)
    pages = models.PositiveIntegerField()
    price = models.DecimalField(max_digits=6, decimal_places=2)
    published = models.DateField(null=True, blank=True)
    added_at = models.DateTimeField(auto_now_add=True)
    on_loan = models.BooleanField(default=False)
    author = models.ForeignKey(Author, related_name="books", on_delete=models.CASCADE)


class Review(models.Model):
    book = models.ForeignKey(Book, related_name="reviews", on_delete=models.CASCADE)
    stars = models.IntegerField()
    text = models.TextField(blank=True)
