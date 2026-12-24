from django.db import models


class Band(models.Model):
    name = models.CharField(max_length=80)
    genre = models.CharField(max_length=20, null=True, blank=True)
    members = models.IntegerField(default=1)
    fee = models.DecimalField(max_digits=8, decimal_places=2)
    active = models.BooleanField(default=True)
    founded = models.DateField(null=True)
