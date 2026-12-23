"""Otto for scripts in Python: `from otto import pm`."""
import json as _json
import linecache as _linecache
import os as _os
import sys as _sys
import threading as _threading
import traceback as _traceback

_lock = _threading.Lock()
_answers = None


class PmError(Exception):
    """What Otto answered instead of doing it."""


def _call(op, *args):
    global _answers
    texts = [op, *args]
    for text in texts:
        if "\0" in text:
            raise PmError("a text for Otto can't have a NUL character in it")
    question = "\0".join([str(len(texts)), *texts, ""]).encode("utf-8", "replace")
    with _lock:
        if _answers is None:
            _answers = _os.fdopen(9, "rb")
        while question:
            question = question[_os.write(8, question):]
        tag, text = _read(), _read()
    if tag == "e":
        raise PmError(text)
    if tag == "f":
        with open(text, encoding="utf-8", newline="") as file:
            return file.read()
    return text if tag == "s" else None


def _read():
    out = bytearray()
    while True:
        byte = _answers.read(1)
        if not byte:
            raise PmError("Otto does not answer any more")
        if byte == b"\0":
            return out.decode("utf-8", "replace")
        out += byte


def _text(value):
    return value if isinstance(value, str) else _dumps(value)


def _dumps(value):
    return _json.dumps(value, ensure_ascii=False, separators=(",", ":"))


class _Variables:
    def get(self, key):
        return _call("var.get", str(key))

    def set(self, key, value):
        _call("var.set", str(key), _text(value))

    def unset(self, key):
        _call("var.unset", str(key))

    def has(self, key):
        return _call("var.has", str(key)) is not None

    def toObject(self):
        return _json.loads(_call("var.all"))


class _RequestHeaders:
    def get(self, name):
        return _call("request.header.get", name)

    def upsert(self, name, value):
        _call("request.header.upsert", name, _text(value))

    def add(self, name, value):
        _call("request.header.add", name, _text(value))

    def remove(self, name):
        _call("request.header.remove", name)


def _field(op):
    return property(lambda self: _call(op), lambda self, value: _call(op, _text(value)) and None)


class _Request:
    headers = _RequestHeaders()
    method = _field("request.method")
    url = _field("request.url")
    body = _field("request.body")


class _ResponseHeaders:
    def get(self, name):
        return _call("response.header", name)

    def has(self, name):
        return self.get(name) is not None

    def toObject(self):
        return _json.loads(_call("response.headers"))


class _Response:
    headers = _ResponseHeaders()
    code = property(lambda self: int(_call("response.code")))
    status = property(lambda self: _call("response.status"))
    responseTime = property(lambda self: int(_call("response.time")))

    def text(self):
        return _call("response.text")

    def json(self):
        return _json.loads(self.text())


class _Jwt:
    def sign(self, claims, key, **options):
        named = [name + "=" + str(value) for name, value in options.items() if value is not None]
        claims = claims if isinstance(claims, str) else _dumps(claims)
        return _call("jwt", claims, key or "", *named)


class _Crypto:
    def hmacSha256(self, text, key, encoding="hex"):
        return _call("hmac", str(text), key or "", encoding)


def _short(value):
    try:
        return _dumps(value)
    except (TypeError, ValueError):
        return repr(value)


class _Expect:
    def __init__(self, actual):
        self._actual = actual

    def _check(self, ok, what):
        if not ok:
            raise AssertionError("expected " + _short(self._actual) + " " + what)

    def toBe(self, value):
        self._check(self._actual == value, "to equal " + _short(value))

    toEqual = toBe

    def toContain(self, value):
        self._check(value in self._actual, "to include " + _short(value))

    def toBeTruthy(self):
        self._check(self._actual, "to be truthy")

    def toBeFalsy(self):
        self._check(not self._actual, "to be falsy")

    def above(self, value):
        self._check(self._actual > value, "to be above " + _short(value))

    def below(self, value):
        self._check(self._actual < value, "to be below " + _short(value))


class _Test:
    """`with pm.test("name"):`"""

    def __init__(self, name):
        self._name = name

    def __enter__(self):
        return self

    def __exit__(self, kind, error, trace):
        if kind is None:
            _call("test", self._name)
            return False
        if not issubclass(kind, Exception):
            return False
        _call("test", self._name, _about(error, trace)[1])
        return True


class _Pm:
    environment = variables = globals = _Variables()
    request = _Request()
    response = _Response()
    jwt = _Jwt()
    crypto = _Crypto()

    def test(self, name, check=None):
        if check is None:
            return _Test(name)
        with _Test(name):
            check()

    def expect(self, actual):
        return _Expect(actual)

    def log(self, *values):
        print(*(_text(value) for value in values))


pm = _Pm()


def _about(error, trace):
    """The line of the script an error is about, and its text."""
    if isinstance(error, SyntaxError) and error.filename == "script.py":
        return error.lineno, type(error).__name__ + ": " + error.msg
    lines = [line for frame, line in _traceback.walk_tb(trace)
             if frame.f_code.co_filename == "script.py"]
    line = lines[-1] if lines else None
    if isinstance(error, ModuleNotFoundError) and error.name:
        name = error.name.split(".")[0]
        return line, ("Python scripts can use the standard library only; \u201c" + name
                      + "\u201d is not part of it.")
    text = str(error)
    if isinstance(error, PmError):
        return line, text
    if isinstance(error, AssertionError):
        return line, text or _linecache.getline("script.py", line or 0).strip() + " is not true"
    return line, type(error).__name__ + (": " + text if text else "")


def _fail(line, text):
    _sys.stdout.flush()
    _sys.stderr.flush()
    _call("fail", str(line or ""), text.replace("\0", " "))
    _os._exit(1)


def _run(path):
    with open(path, encoding="utf-8") as file:
        source = file.read()
    _linecache.cache["script.py"] = (len(source), None, source.splitlines(True), "script.py")
    try:
        code = compile(source, "script.py", "exec", dont_inherit=True)
        exec(code, {"__name__": "__main__", "__file__": "script.py", "pm": pm})
    except SystemExit as stop:
        if stop.code not in (None, 0):
            _fail(None, "the script ended with " + str(stop.code))
    except BaseException as error:
        _fail(*_about(error, error.__traceback__))
