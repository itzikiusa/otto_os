from django import forms


class BookingForm(forms.Form):
    guest = forms.CharField(max_length=80)
    seats = forms.IntegerField(min_value=1)
    note = forms.CharField(required=False)
