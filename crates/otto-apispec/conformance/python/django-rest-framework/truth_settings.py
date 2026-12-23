from library.settings import *  # noqa: F403

MIDDLEWARE = ["truth_middleware.Rollback", *MIDDLEWARE]  # noqa: F405
REST_FRAMEWORK = {**REST_FRAMEWORK, "SCHEMA_COERCE_PATH_PK": False}  # noqa: F405
SPECTACULAR_SETTINGS = {"COMPONENT_SPLIT_REQUEST": True, "DISABLE_ERRORS_AND_WARNINGS": True}
