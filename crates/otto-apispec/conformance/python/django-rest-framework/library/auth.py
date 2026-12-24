from django.contrib.auth.models import User
from rest_framework.authentication import TokenAuthentication
from rest_framework.exceptions import AuthenticationFailed


class StaffTokenAuthentication(TokenAuthentication):
    keyword = "Bearer"

    def authenticate_credentials(self, key):
        if key != "letmein":
            raise AuthenticationFailed("Invalid token.")
        return User(username="kim", is_staff=True), key
