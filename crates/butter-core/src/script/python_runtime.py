# Butter's Python script runtime. Butter starts one of these per collection
# and sends it runs, one at a time, as JSON lines; the scripts' API calls
# back into Butter the same way. It speaks over copies of the standard input
# and output, which are then pointed elsewhere, so a script that prints or
# reads never mixes with the messages.

import ast
import asyncio
import inspect
import io
import json
import linecache
import math
import os
import re
import sys
import traceback

_inbox = os.fdopen(os.dup(0), "rb")
_outbox = os.fdopen(os.dup(1), "w", encoding="utf-8", newline="\n")
_null = os.open(os.devnull, os.O_RDONLY)
os.dup2(_null, 0)
os.close(_null)
# What scripts write straight to the output goes to the error output, which
# Butter shows when Python stops unexpectedly.
os.dup2(2, 1)
sys.stdin = open(os.devnull, "r")
sys.stdout = io.TextIOWrapper(os.fdopen(os.dup(2), "wb"), encoding="utf-8", line_buffering=True)

_REAL_STDOUT = sys.stdout
_REAL_STDERR = sys.stderr
_ROOT = os.getcwd()
# `python -c` puts the current folder first; the collection's own modules go
# last instead, so they never hide the standard library's.
if sys.path and sys.path[0] in ("", _ROOT):
    sys.path.pop(0)
sys.path.append(_ROOT)
_BASE_MODULES = set(sys.modules)


def _send(message):
    _outbox.write(json.dumps(message, ensure_ascii=False, default=str) + "\n")
    _outbox.flush()


def _receive():
    line = _inbox.readline()
    if not line:
        os._exit(0)
    return json.loads(line)


def _call(op, *args):
    _send({"host": op, "args": list(args)})
    reply = _receive()
    if "error" in reply:
        raise ValueError(reply["error"])
    return reply.get("ok")


# Values as text, for logs and failed checks.
def _show(value, limit=300):
    if isinstance(value, Response):
        return "response %s%s" % (value.status, " " + value.status_text if value.status_text else "")
    text = repr(value)
    if len(text) > limit:
        text = text[:limit] + "…"
    return text


def _log_text(value):
    if isinstance(value, str):
        return value
    if isinstance(value, (dict, list)):
        try:
            return json.dumps(value, indent=2, ensure_ascii=False)
        except (TypeError, ValueError):
            pass
    if isinstance(value, Response):
        return _show(value)
    return str(value)


class _Console:
    def _write(self, level, args):
        _call("log", level, " ".join(_log_text(a) for a in args))

    def log(self, *args):
        self._write("log", args)

    def info(self, *args):
        self._write("info", args)

    def warn(self, *args):
        self._write("warn", args)

    warning = warn

    def error(self, *args):
        self._write("error", args)

    def debug(self, *args):
        self._write("debug", args)

    dir = log


console = _Console()


class _LogStream(io.TextIOBase):
    """`print` and `sys.stdout`: each line written is a log line."""

    def __init__(self, level):
        self._level = level
        self._buffer = ""

    def writable(self):
        return True

    def write(self, text):
        self._buffer += text
        if "\n" in self._buffer:
            done, _, self._buffer = self._buffer.rpartition("\n")
            _call("log", self._level, done)
        return len(text)

    def flush(self):
        if self._buffer:
            text, self._buffer = self._buffer, ""
            _call("log", self._level, text)


# Variables. Scopes: any (what {{name}} would give), runtime, environment,
# collection, folder, request and process (the process's environment).
def _get(scope, name):
    value = _call("get", scope, str(name))
    return None if value is None else json.loads(value)


def _set(scope, name, value, persist=False):
    if callable(value):
        raise TypeError("can't store %s in a variable" % _show(value))
    if value is not None and scope != "runtime" and not isinstance(value, str):
        # As JavaScript writes it, so either language reads the same text.
        value = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    _call("set", scope, str(name), value, bool(persist))


def interpolate(value):
    """Fills in {{name}} placeholders, in text or in every string inside data."""
    if isinstance(value, str):
        return _call("interpolate", value)
    if isinstance(value, list):
        return [interpolate(v) for v in value]
    if isinstance(value, dict):
        return {k: interpolate(v) for k, v in value.items()}
    return value


class _Vars:
    def get(self, name, default=None):
        value = _get("any", name)
        return default if value is None else value

    def set(self, name, value):
        _set("runtime", name, value)

    def has(self, name):
        return _get("any", name) is not None

    def unset(self, name):
        _set("runtime", name, None)

    def interpolate(self, value):
        return interpolate(value)

    def to_dict(self):
        return json.loads(_call("keys", "any"))

    def collection(self, name):
        return _get("collection", name)

    def folder(self, name):
        return _get("folder", name)

    def request(self, name):
        return _get("request", name)

    def process(self, name):
        return _get("process", name)

    def clear(self):
        _call("clear")

    def __getitem__(self, name):
        value = _get("any", name)
        if value is None:
            raise KeyError(name)
        return value

    def __setitem__(self, name, value):
        self.set(name, value)

    def __delitem__(self, name):
        self.unset(name)

    def __contains__(self, name):
        return self.has(name)


class _Env:
    def __init__(self, name):
        self.name = name

    def get(self, name, default=None):
        value = _get("environment", name)
        return default if value is None else value

    def set(self, name, value, persist=False):
        _set("environment", name, value, persist)

    def has(self, name):
        return _get("environment", name) is not None

    def unset(self, name, persist=False):
        _set("environment", name, None, persist)

    def to_dict(self):
        return json.loads(_call("keys", "environment"))

    def __getitem__(self, name):
        value = _get("environment", name)
        if value is None:
            raise KeyError(name)
        return value

    def __setitem__(self, name, value):
        self.set(name, value)

    def __delitem__(self, name):
        self.unset(name)

    def __contains__(self, name):
        return self.has(name)


_FIXED_BODIES = ("multipart", "file", "unknown")


def _script_body(mode, body):
    def parse(text):
        try:
            return json.loads(text)
        except ValueError:
            return text

    if mode == "json":
        return parse(body)
    if mode == "form":
        return {name: value for name, value in body}
    if mode == "graphql":
        variables = body.get("variables") or ""
        return {"query": body.get("query"), "variables": parse(variables) if variables.strip() else variables}
    return body


def _count(what, value):
    try:
        number = float(value)
    except (TypeError, ValueError):
        number = float("nan")
    if not math.isfinite(number) or number < 0:
        raise ValueError("%s: %s isn't a number of 0 or more" % (what, _show(value)))
    return round(number)


class Request:
    """The request, before {{placeholders}} are filled in. Header names match
    ignoring case."""

    def __init__(self, data):
        self._data = data
        self.method = data["method"]
        self.url = data["url"]
        self.headers = {}
        for name, value in data["headers"]:
            self.headers[name] = value
        self._mode = data["bodyMode"]
        self._body = _script_body(self._mode, data["body"])
        self._initial = json.dumps(self._body, sort_keys=False, default=str)
        self.timeout = data.get("timeout")
        self.max_redirects = data.get("maxRedirects")

    @property
    def name(self):
        return self._data["name"]

    @property
    def body(self):
        return self._body

    @body.setter
    def body(self, value):
        mode = self._mode
        if mode in _FIXED_BODIES:
            raise TypeError("req.body: a %s body can't be changed from a script" % mode)
        if mode == "form" and not isinstance(value, dict):
            raise TypeError("req.body: a form body must be a dict of fields")
        if mode == "graphql" and not isinstance(value, dict):
            raise TypeError('req.body: a GraphQL body must be {"query": …, "variables": …}')
        self._body = value

    def _key(self, name):
        name = str(name).lower()
        for key in self.headers:
            if key.lower() == name:
                return key
        return None

    def get_header(self, name, default=None):
        key = self._key(name)
        return default if key is None else self.headers[key]

    def set_header(self, name, value):
        key = self._key(name)
        self.headers[str(name) if key is None else key] = str(value)

    def set_headers(self, headers):
        self.headers.clear()
        for name, value in (headers or {}).items():
            self.set_header(name, value)

    def delete_header(self, name):
        key = self._key(name)
        if key is not None:
            del self.headers[key]

    def set_timeout(self, ms):
        self.timeout = _count("req.set_timeout", ms)

    def set_max_redirects(self, count):
        self.max_redirects = _count("req.set_max_redirects", count)

    def __repr__(self):
        return "<request %s %s>" % (self.method, self.url)

    def _finish(self):
        out = {
            "method": str(self.method).upper(),
            "url": str(self.url),
            "headers": [[str(n), str(v)] for n, v in self.headers.items() if v is not None],
            "timeout": _whole(self.timeout),
            "maxRedirects": _whole(self.max_redirects),
        }
        if self._mode not in _FIXED_BODIES and json.dumps(self._body, default=str) != self._initial:
            out["body"] = self._render_body(self._body)
        return out

    def _render_body(self, value):
        def as_text(v):
            return v if isinstance(v, str) else json.dumps(v, ensure_ascii=False, separators=(",", ":"))

        def as_json(v):
            return json.dumps(v, indent=2, ensure_ascii=False)

        mode = self._mode
        if mode == "none":
            if value is None:
                return "none"
            return {"text": value} if isinstance(value, str) else {"json": as_json(value)}
        if mode == "json":
            return {"text": value} if isinstance(value, str) else {"json": as_json(value)}
        if mode == "form":
            return {"fields": [[str(n), as_text(v)] for n, v in value.items()]}
        if mode == "graphql":
            query = value.get("query")
            variables = value.get("variables")
            return {
                "graphql": {
                    "query": None if query is None else as_text(query),
                    "variables": None
                    if variables is None
                    else (variables if isinstance(variables, str) else as_json(variables)),
                }
            }
        return {"text": as_text(value)}


def _whole(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
        return None
    return max(0, int(value))


def _path_steps(path):
    path = str(path)
    if re.search(r"\.\.|\[\?|\*", path):
        raise ValueError('"%s" uses query syntax Butter doesn\'t support; use a path such as "items[0].id"' % path)
    steps = []
    for step in re.findall(r"[^.\[\]]+|\[\d+\]|\['[^']*'\]|\[\"[^\"]*\"\]", path):
        if re.fullmatch(r"\[\d+\]", step):
            steps.append(int(step[1:-1]))
        elif step.startswith("["):
            steps.append(step[2:-2])
        else:
            steps.append(step)
    return steps


def _query(value, path):
    if path is None or path == "":
        return value
    for step in _path_steps(path):
        if value is None:
            return None
        if isinstance(value, list) and isinstance(step, int):
            value = value[step] if -len(value) <= step < len(value) else None
        elif isinstance(value, list) and isinstance(step, str) and step == "length":
            value = len(value)
        elif isinstance(value, dict):
            value = value.get(str(step))
        else:
            return None
    return value


class Response:
    """The response. `res("items[0].id")` reads a path in the body."""

    def __init__(self, data):
        self._data = data
        self.status = data["status"]
        self.status_text = data["statusText"]
        headers = {}
        for name, value in data["headers"]:
            key = name.lower()
            if key == "set-cookie":
                headers.setdefault(key, []).append(value)
            elif key in headers:
                headers[key] = headers[key] + ", " + value
            else:
                headers[key] = value
        self.headers = headers
        self.time = data["time"]
        self.size = data["size"]
        self._parsed = False
        self._body = None

    @property
    def body(self):
        if not self._parsed:
            self._parsed = True
            text = self._data["body"]
            try:
                self._body = "" if text == "" else json.loads(text)
            except ValueError:
                self._body = text
        return self._body

    def __call__(self, path=None):
        return _query(self.body, path)

    def get_header(self, name, default=None):
        return self.headers.get(str(name).lower(), default)

    def text(self):
        return self._data["body"]

    def json(self):
        try:
            return json.loads(self._data["body"])
        except ValueError as error:
            raise ValueError("the response body isn't JSON: %s" % error) from None

    def __repr__(self):
        return "<%s>" % _show(self)


class _Runner:
    """The collection run this send is in."""

    def __init__(self, iteration):
        iteration = iteration or {}
        self.iteration = iteration.get("index", 0)
        self.iterations = iteration.get("count", 1)
        self.data = dict(iteration.get("data") or {})

    def skip_request(self):
        _call("control", "skip")

    def stop(self):
        _call("control", "stop")

    def set_next_request(self, name):
        if name is None:
            _call("control", "stop")
        else:
            _call("control", "next", str(name))


class _Collection:
    def __init__(self, info):
        self.name = info.get("collection")
        self.dir = info.get("collectionDir")


# expect(value): chained checks, such as expect(res.status).to.equal(200).
# `not` and `and` are Python words, so they are `not_` and `and_`.
class ExpectationError(AssertionError):
    def __init__(self, message, expected=None, actual=None, has_expected=False):
        super().__init__(message)
        self.has_expected = has_expected
        self.expected = expected
        self.actual = actual


class _Skipped(BaseException):
    """Raised by `skip`, to leave the test it is in. Not an `Exception`, so a
    test that catches those is still skipped."""

    def __init__(self, reason=None):
        super().__init__("skip() only works inside a test")
        self.reason = "" if reason is None else str(reason)


def skip(reason=None):
    raise _Skipped(reason)


_MISSING = object()


def _same(a, b):
    if isinstance(a, bool) != isinstance(b, bool):
        return False
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(_same(a[k], b[k]) for k in a)
    if isinstance(a, (list, tuple)) and isinstance(b, (list, tuple)):
        return len(a) == len(b) and all(_same(x, y) for x, y in zip(a, b))
    if isinstance(a, float) and isinstance(b, float) and math.isnan(a) and math.isnan(b):
        return True
    try:
        return bool(a == b)
    except Exception:
        return False


def _size(value):
    try:
        return len(value)
    except TypeError:
        raise TypeError("%s has no length" % _show(value)) from None


_TYPES = {
    "string": str,
    "str": str,
    "number": (int, float),
    "int": int,
    "integer": int,
    "float": float,
    "boolean": bool,
    "bool": bool,
    "object": dict,
    "dict": dict,
    "array": list,
    "list": list,
    "null": type(None),
    "none": type(None),
}


class _Chain:
    """A word that both checks and chains: `.length(3)` and `.length.above(2)`."""

    def __init__(self, assertion, check):
        self._assertion = assertion
        self._check = check

    def __call__(self, *args):
        self._check(*args)
        return self._assertion

    def __getattr__(self, name):
        return getattr(self._assertion, name)


class Assertion:
    def __init__(self, subject, message=None):
        self._subject = subject
        self._message = message
        self._negate = False
        self._deep = False
        self._length = False
        self._contains = False

    def __getattr__(self, name):
        raise AttributeError("expect(…).%s isn't a check Butter knows" % name)

    # Words that read well and do nothing.
    def _self(self):
        return self

    to = be = been = is_ = that = which = and_ = has = have = with_ = at = of = same = but = does = still = also = property(_self)

    @property
    def not_(self):
        self._negate = not self._negate
        return self

    @property
    def deep(self):
        self._deep = True
        return self

    def _check(self, ok, what, details=None):
        if bool(ok) != self._negate:
            return
        text = "expected %s to %s%s" % (_show(self._subject), "not " if self._negate else "", what)
        if self._message:
            text = "%s: %s" % (self._message, text)
        if details is None:
            raise ExpectationError(text)
        raise ExpectationError(text, details[0], details[1], True)

    def _value(self):
        return _size(self._subject) if self._length else self._subject

    def _number(self):
        value = self._value()
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise TypeError("expected %s to be a number" % _show(value))
        return value

    def _compared(self, what):
        if self._length:
            return "have a length %s (it is %s)" % (what, self._value())
        return "be %s" % what

    @property
    def ok(self):
        if isinstance(self._subject, Response):
            self._check(self._subject.status == 200, "be OK (status 200)")
        else:
            self._check(self._subject, "be truthy")
        return self

    @property
    def true(self):
        self._check(self._subject is True, "be True")
        return self

    @property
    def false(self):
        self._check(self._subject is False, "be False")
        return self

    @property
    def none(self):
        self._check(self._subject is None, "be None")
        return self

    null = none

    @property
    def exist(self):
        self._check(self._subject is not None, "exist")
        return self

    @property
    def empty(self):
        self._check(_size(self._subject) == 0, "be empty")
        return self

    @property
    def nan(self):
        value = self._subject
        self._check(isinstance(value, float) and math.isnan(value), "be NaN")
        return self

    def equal(self, expected):
        value = self._value()
        what = "have a length of" if self._length else "deeply equal" if self._deep else "equal"
        self._check(_same(value, expected), "%s %s" % (what, _show(expected)), (_show(expected, 10000), _show(value, 10000)))
        return self

    equals = eq = eql = equal

    def above(self, n):
        value = self._number()
        self._check(value > n, self._compared("above %s" % _show(n)))
        return self

    gt = greater_than = above

    def least(self, n):
        value = self._number()
        self._check(value >= n, self._compared("at least %s" % _show(n)))
        return self

    gte = least

    def below(self, n):
        value = self._number()
        self._check(value < n, self._compared("below %s" % _show(n)))
        return self

    lt = less_than = below

    def most(self, n):
        value = self._number()
        self._check(value <= n, self._compared("at most %s" % _show(n)))
        return self

    lte = most

    def within(self, low, high):
        value = self._number()
        self._check(low <= value <= high, self._compared("within %s..%s" % (_show(low), _show(high))))
        return self

    def close_to(self, n, delta):
        value = self._number()
        self._check(abs(value - n) <= delta, "be close to %s (±%s)" % (_show(n), _show(delta)))
        return self

    approximately = close_to

    def a(self, kind):
        if isinstance(kind, type) or isinstance(kind, tuple):
            ok = isinstance(self._subject, kind)
            name = getattr(kind, "__name__", str(kind))
        else:
            name = str(kind)
            wanted = _TYPES.get(name.lower())
            if wanted is None:
                raise TypeError("expect(…).a(%s): Butter knows the types %s" % (_show(kind), ", ".join(sorted(_TYPES))))
            value = self._subject
            # True and False are ints to Python, but not numbers here.
            ok = isinstance(value, wanted) and (wanted is bool or not isinstance(value, bool))
        article = "an" if name[:1].lower() in "aeiou" else "a"
        self._check(ok, "be %s %s" % (article, name))
        return self

    an = a
    instance_of = a

    def one_of(self, options):
        options = list(options)
        self._check(any(_same(self._subject, o) for o in options), "be one of %s" % _show(options))
        return self

    def satisfy(self, check):
        self._check(check(self._subject), "satisfy %s" % getattr(check, "__name__", "the check"))
        return self

    def string(self, text):
        self._check(isinstance(self._subject, str) and str(text) in self._subject, "contain %s" % _show(text))
        return self

    def match(self, pattern):
        compiled = pattern if hasattr(pattern, "search") else re.compile(str(pattern))
        ok = isinstance(self._subject, str) and compiled.search(self._subject) is not None
        self._check(ok, "match %s" % _show(getattr(compiled, "pattern", pattern)))
        return self

    matches = match

    @property
    def length(self):
        def check(n):
            self._length = False
            size = _size(self._subject)
            self._check(size == n, "have a length of %s (it is %s)" % (n, size))

        self._length = True
        return _Chain(self, check)

    def length_of(self, n):
        size = _size(self._subject)
        self._check(size == n, "have a length of %s (it is %s)" % (n, size))
        return self

    def _includes(self, item):
        subject = self._subject
        if isinstance(subject, str):
            return isinstance(item, str) and item in subject
        if isinstance(subject, dict) and isinstance(item, dict):
            return all(k in subject and _same(subject[k], v) for k, v in item.items())
        if isinstance(subject, dict):
            return item in subject
        try:
            return any(_same(x, item) for x in subject)
        except TypeError:
            raise TypeError("%s can't contain anything" % _show(subject)) from None

    @property
    def include(self):
        def check(item):
            self._check(self._includes(item), "include %s" % _show(item))

        self._contains = True
        return _Chain(self, check)

    includes = contain = contains = include

    def members(self, items):
        items = list(items)
        subject = list(self._subject)
        if self._contains:
            ok = all(any(_same(x, i) for x in subject) for i in items)
            what = "include the members %s"
        else:
            rest = list(subject)
            ok = len(subject) == len(items)
            for item in items:
                found = next((n for n, x in enumerate(rest) if _same(x, item)), None)
                if found is None:
                    ok = False
                    break
                rest.pop(found)
            what = "have the same members as %s"
        self._check(ok, what % _show(items))
        return self

    def keys(self, *names):
        if len(names) == 1 and isinstance(names[0], (list, tuple, set, dict)):
            names = list(names[0])
        subject = self._subject
        if not isinstance(subject, dict):
            raise TypeError("expected %s to be a dict" % _show(subject))
        have = set(subject)
        if self._contains:
            ok = all(n in have for n in names)
        else:
            ok = have == set(names)
        self._check(ok, "have the keys %s" % ", ".join(_show(n) for n in names))
        return self

    key = keys

    def _property(self, path, value=_MISSING):
        found = True
        current = self._subject
        try:
            for step in _path_steps(path) if not isinstance(path, int) else [path]:
                if isinstance(current, dict) and step in current:
                    current = current[step]
                elif isinstance(current, list) and isinstance(step, int) and -len(current) <= step < len(current):
                    current = current[step]
                else:
                    found = False
                    break
        except ValueError:
            raise
        if value is _MISSING:
            self._check(found, "have the property %s" % _show(path))
            if found:
                self._subject = current
        else:
            self._check(
                found and _same(current, value),
                "have the property %s of %s" % (_show(path), _show(value)),
                (_show(value, 10000), _show(current, 10000) if found else "(missing)"),
            )
        return self

    def raises(self, kind=Exception, pattern=None):
        try:
            self._subject()
        except _Skipped:
            raise
        except BaseException as error:
            if not isinstance(error, kind):
                self._check(False, "raise %s, but it raised %r" % (kind.__name__, error))
            elif pattern is not None and re.search(str(pattern), str(error)) is None:
                self._check(False, "raise an error matching %s, but it said %s" % (_show(pattern), _show(str(error))))
            else:
                self._check(True, "raise")
            return self
        self._check(False, "raise %s" % getattr(kind, "__name__", kind))
        return self

    throw = raises

    def _response(self):
        if not isinstance(self._subject, Response):
            raise TypeError("expected %s to be the response" % _show(self._subject))
        return self._subject

    def status(self, code):
        response = self._response()
        self._check(response.status == code, "have status %s (it is %s)" % (code, response.status), (str(code), str(response.status)))
        return self

    def header(self, name, value=_MISSING):
        response = self._response()
        actual = response.get_header(name)
        if value is _MISSING:
            self._check(actual is not None, "have the header %s" % _show(name))
        else:
            self._check(
                actual is not None and (value.search(actual) is not None if hasattr(value, "search") else actual == value),
                "have the header %s of %s" % (_show(name), _show(value)),
                (_show(value), _show(actual)),
            )
        return self

    @property
    def json(self):
        response = self._response()
        try:
            json.loads(response.text())
            ok = True
        except ValueError:
            ok = False
        self._check(ok, "have a JSON body")
        return self

    def body(self, expected):
        response = self._response()
        self._check(_same(response.body, expected), "have the body %s" % _show(expected), (_show(expected, 10000), _show(response.body, 10000)))
        return self

    def json_body(self, path=_MISSING, value=_MISSING):
        response = self._response()
        body = response.body
        if path is _MISSING:
            self._check(not isinstance(body, str), "have a JSON body")
        elif value is _MISSING:
            self._check(_query(body, path) is not None, "have %s in its JSON body" % _show(path))
        else:
            actual = _query(body, path)
            self._check(_same(actual, value), "have %s of %s in its JSON body" % (_show(path), _show(value)), (_show(value, 10000), _show(actual, 10000)))
        return self


# Defined last, as `property` is Python's own word in the class above.
Assertion.property = Assertion._property


def expect(subject, message=None):
    return Assertion(subject, message)


def _fail(message=None):
    raise ExpectationError("expect.fail() was called" if message is None else str(message))


expect.fail = _fail


class _Run:
    """One run of scripts: their API objects and where they are."""

    def __init__(self, job):
        data = job["input"]
        self.scripts = job["scripts"]
        self.files = {script["file"]: index for index, script in enumerate(self.scripts)}
        self.loop = asyncio.new_event_loop()
        self.pending = []
        self.test_count = 0
        self.request = Request(data["request"])
        self.response = Response(data["response"]) if data.get("response") else None
        info = data.get("info") or {}
        self.api = {
            "req": self.request,
            "res": self.response,
            "vars": _Vars(),
            "env": _Env(info.get("environment")),
            "runner": _Runner(data.get("iteration")),
            "collection": _Collection(info),
            "test": self.test,
            "skip": skip,
            "expect": expect,
            "console": console,
            "interpolate": interpolate,
            "ExpectationError": ExpectationError,
        }

    def where(self, tb):
        """The innermost frame of a traceback in one of the scripts."""
        found = None
        for frame, line in traceback.walk_tb(tb):
            index = self.files.get(frame.f_code.co_filename)
            if index is not None:
                found = (index, line)
        return found

    def failure(self, error):
        if isinstance(error, ExpectationError):
            message = str(error)
        elif isinstance(error, AssertionError):
            message = str(error) or self.assert_text(error)
        elif isinstance(error, _Skipped):
            message = str(error)
        else:
            message = "%s: %s" % (type(error).__name__, error) if str(error) else type(error).__name__
        out = {"message": message}
        if isinstance(error, ExpectationError) and error.has_expected:
            out["expected"] = error.expected
            out["actual"] = error.actual
        where = self.where(error.__traceback__)
        if where is not None:
            out["script"], out["line"] = where
        return out

    def assert_text(self, error):
        where = self.where(error.__traceback__)
        if where is not None:
            script = self.scripts[where[0]]
            line = linecache.getline(script["file"], where[1]).strip()
            if line:
                return "%s failed" % line
        return "the assertion failed"

    def test(self, name, fn=None):
        """`test("name", fn)`, or `@test("name")` above a function. A test may
        be `async`."""
        if fn is None and callable(name):
            fn, name = name, name.__name__.replace("_", " ").strip()
        if fn is None:
            def decorator(fn):
                self.test(name, fn)
                return fn

            return decorator
        index = self.test_count
        self.test_count += 1
        name = str(name)

        def report(error=None):
            if isinstance(error, _Skipped):
                _call("test", {"index": index, "name": name, "skipped": error.reason})
                return
            _call("test", {"index": index, "name": name, "failure": None if error is None else self.failure(error)})

        try:
            result = fn()
        except (Exception, _Skipped) as error:
            report(error)
            return fn
        if inspect.isawaitable(result):
            async def wait():
                try:
                    await result
                except (Exception, _Skipped) as error:
                    report(error)
                else:
                    report()

            if self.loop.is_running():
                self.pending.append(self.loop.create_task(wait()))
            else:
                self.loop.run_until_complete(wait())
        else:
            report()
        return fn

    def run(self):
        for index, script in enumerate(self.scripts):
            source = script["source"]
            linecache.cache[script["file"]] = (len(source), None, source.splitlines(True), script["file"])
            namespace = dict(self.api)
            namespace["__name__"] = "__main__"
            namespace["__file__"] = os.path.join(_ROOT, script["file"])
            namespace["__builtins__"] = __builtins__
            try:
                code = compile(source, script["file"], "exec", flags=ast.PyCF_ALLOW_TOP_LEVEL_AWAIT, dont_inherit=True)
            except SyntaxError as error:
                message = "SyntaxError: %s" % error.msg
                return {"error": {"message": message, "script": index, "line": error.lineno or 1}}
            try:
                result = eval(code, namespace)
                if inspect.isawaitable(result):
                    self.loop.run_until_complete(result)
                if self.pending:
                    self.loop.run_until_complete(asyncio.gather(*self.pending))
                    self.pending = []
            except SystemExit as error:
                failure = self.failure(error)
                failure["message"] = "the script called exit(%s)" % ("" if error.code is None else _show(error.code))
                return {"error": failure}
            except (Exception, _Skipped) as error:
                return {"error": self.failure(error)}
            finally:
                sys.stdout.flush()
                sys.stderr.flush()
        return {"done": {"request": self.request._finish(), "unfinished": []}}


def _forget_collection_modules():
    """Imports the collection's own modules afresh each run, so edits to them
    count; packages installed in the environment stay loaded."""
    root = os.path.join(os.path.realpath(_ROOT), "")
    for name in list(sys.modules):
        if name in _BASE_MODULES:
            continue
        file = getattr(sys.modules.get(name), "__file__", None)
        if file and os.path.realpath(file).startswith(root):
            del sys.modules[name]


def _serve():
    _send({"ready": "%d.%d.%d" % sys.version_info[:3]})
    while True:
        message = _receive()
        job = message.get("run")
        if job is None:
            continue
        _forget_collection_modules()
        os.chdir(_ROOT)
        sys.stdout = _LogStream("log")
        sys.stderr = _LogStream("error")
        try:
            run = _Run(job)
            try:
                result = run.run()
            finally:
                run.loop.close()
        except Exception as error:
            result = {"error": {"message": "Butter's Python runtime failed: %s: %s" % (type(error).__name__, error)}}
        finally:
            sys.stdout = _REAL_STDOUT
            sys.stderr = _REAL_STDERR
        _send(result)


_serve()
