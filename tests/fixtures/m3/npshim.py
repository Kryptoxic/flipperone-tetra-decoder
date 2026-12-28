"""Minimal numpy shim: just enough for tetraear.core.lower_mac's RCPC/Viterbi
functions to run unmodified, so the real Python reference can act as an oracle."""

import sys
import types


class DType:
    def __init__(self, name, kind, bits, signed):
        self.name = name
        self.kind = kind
        self.bits = bits
        self.signed = signed

    def cast(self, v):
        if self.kind == "f":
            return float(v)
        v = int(v)
        m = 1 << self.bits
        v &= m - 1
        if self.signed and v >= m // 2:
            v -= m
        return v

    def __repr__(self):
        return f"dtype({self.name})"

    def __eq__(self, o):
        return isinstance(o, DType) and o.name == self.name

    def __ne__(self, o):
        return not self.__eq__(o)

    def __hash__(self):
        return hash(self.name)


uint8 = DType("uint8", "u", 8, False)
int16 = DType("int16", "i", 16, True)
int8 = DType("int8", "i", 8, True)
int32 = DType("int32", "i", 32, True)
float64 = DType("float64", "f", 64, True)


class ndarray:
    """Row-major flat storage with an explicit shape; supports 1-D and 2-D."""

    def __init__(self, data, shape, dtype):
        self.data = data
        self.shape = tuple(shape)
        self.dtype = dtype

    # -- helpers ---------------------------------------------------------
    def _flat_index(self, key):
        if len(self.shape) == 1:
            return key
        r, c = key
        return r * self.shape[1] + c

    def __len__(self):
        return self.shape[0]

    def __iter__(self):
        if len(self.shape) == 1:
            return iter(self.data)
        return iter(self[i] for i in range(self.shape[0]))

    def __getitem__(self, key):
        if isinstance(key, tuple):
            return self.data[self._flat_index(key)]
        if isinstance(key, slice):
            if len(self.shape) != 1:
                raise NotImplementedError
            sub = self.data[key]
            return ndarray(sub, (len(sub),), self.dtype)
        if len(self.shape) == 2:
            row = self.data[key * self.shape[1] : (key + 1) * self.shape[1]]
            return ndarray(row, (self.shape[1],), self.dtype)
        return self.data[key]

    def __setitem__(self, key, value):
        if isinstance(key, tuple):
            self.data[self._flat_index(key)] = self.dtype.cast(value)
        elif isinstance(key, slice):
            vals = list(value)
            idx = range(*key.indices(len(self.data)))
            for i, v in zip(idx, vals):
                self.data[i] = self.dtype.cast(v)
        else:
            self.data[key] = self.dtype.cast(value)

    def astype(self, dtype, copy=True):
        return ndarray([dtype.cast(v) for v in self.data], self.shape, dtype)

    def tolist(self):
        if len(self.shape) == 1:
            return list(self.data)
        return [list(self[i].data) for i in range(self.shape[0])]

    def _elementwise(self, other, op):
        if isinstance(other, ndarray):
            vals = [op(a, b) for a, b in zip(self.data, other.data)]
        else:
            vals = [op(a, other) for a in self.data]
        return ndarray(vals, self.shape, DType("bool", "b", 8, False))

    def __eq__(self, o):
        return self._elementwise(o, lambda a, b: a == b)

    def __ne__(self, o):
        return self._elementwise(o, lambda a, b: a != b)

    def __and__(self, o):
        return self._elementwise(o, lambda a, b: bool(a) and bool(b))

    def __repr__(self):
        return f"ndarray({self.tolist()!r}, {self.dtype})"


def _flatten(seq, shape=None):
    if seq and isinstance(seq[0], (list, tuple)):
        rows = [list(r) for r in seq]
        flat = [v for r in rows for v in r]
        return flat, (len(rows), len(rows[0]))
    flat = list(seq)
    return flat, (len(flat),)


def array(obj, dtype=None, copy=True):
    if isinstance(obj, ndarray):
        d = dtype or obj.dtype
        return ndarray([d.cast(v) for v in obj.data], obj.shape, d)
    flat, shape = _flatten(list(obj))
    d = dtype or float64
    return ndarray([d.cast(v) for v in flat], shape, d)


def _shape_of(shape):
    return (shape,) if isinstance(shape, int) else tuple(shape)


def full(shape, value, dtype=None):
    sh = _shape_of(shape)
    d = dtype or float64
    n = 1
    for s in sh:
        n *= s
    return ndarray([d.cast(value)] * n, sh, d)


def zeros(shape, dtype=None):
    return full(shape, 0, dtype or float64)


def any(arr):
    return __builtins__["any"](arr.data) if isinstance(__builtins__, dict) else bool(sum(1 for v in arr.data if v))


def argmax(arr):
    best = 0
    for i in range(1, len(arr.data)):
        if arr.data[i] > arr.data[best]:
            best = i
    return best


def install():
    mod = types.ModuleType("numpy")
    for name in (
        "ndarray", "uint8", "int16", "int8", "int32", "float64",
        "array", "full", "zeros", "any", "argmax",
    ):
        setattr(mod, name, globals()[name])
    mod.abs = abs
    sys.modules["numpy"] = mod
    return mod
