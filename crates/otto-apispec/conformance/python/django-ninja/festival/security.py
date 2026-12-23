from ninja.security import APIKeyHeader, APIKeyQuery, HttpBasicAuth, HttpBearer


class AuthBearer(HttpBearer):
    def authenticate(self, request, token):
        if token == "letmein":
            return token


class HeaderKey(APIKeyHeader):
    param_name = "X-Api-Key"

    def authenticate(self, request, key):
        return key if key == "letmein" else None


class QueryKey(APIKeyQuery):
    param_name = "api_key"

    def authenticate(self, request, key):
        return key if key == "letmein" else None


class BasicAuth(HttpBasicAuth):
    def authenticate(self, request, username, password):
        return username if password == "letmein" else None
