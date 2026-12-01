# SPDX-License-Identifier: MPL-2.0
"""Usage: python3 smoke.py /path/to/libdeeptime_ffi.so"""
import ctypes as c
import sys
from concurrent.futures import ThreadPoolExecutor

lib = c.CDLL(sys.argv[1])
handle = c.c_void_p
u32 = c.c_uint32
i32 = c.c_int32
i64 = c.c_int64


class Realization(c.Structure):
    _fields_ = [
        ("struct_size", u32), ("projection", u32), ("circumference_units", i64),
        ("min_y", i32), ("max_y", i32), ("sea_level_y", i32), ("depth_mode", u32),
        ("land_m_per_unit", c.c_double), ("ocean_m_per_unit", c.c_double),
    ]


class Projected(c.Structure):
    _fields_ = [
        ("struct_size", u32), ("face", c.c_uint8), ("dir", c.c_double * 3),
        ("u", c.c_double), ("v", c.c_double), ("jacobian", (c.c_double * 2) * 2),
        ("bx", i64), ("bz", i64),
    ]


def bind(name, restype, *args):
    f = getattr(lib, "deeptime_v3_" + name)
    f.argtypes = args
    f.restype = restype
    return f


fixture = bind("planet_fixture_two_age", u32, c.c_uint64, c.POINTER(handle))
planet_free = bind("planet_free", u32, handle)
create = bind("evaluator_create", u32, handle, c.POINTER(Realization), c.POINTER(handle))
release = bind("evaluator_free", u32, handle)
project = bind("project_block", u32, handle, i64, i64, c.POINTER(Projected))
error = bind("last_error", c.c_size_t, c.POINTER(c.c_char), c.c_size_t)


def diagnostic():
    buf = c.create_string_buffer(error(None, 0) + 1)
    error(buf, len(buf))
    return buf.value


p = handle()
assert fixture(99, c.byref(p)) != 0
main_error = diagnostic()
assert main_error
assert fixture(1, c.byref(p)) == 0
for kind in (1, 2, 3):
    r = Realization(c.sizeof(Realization), kind, 65536, -256, 1023, 128, 1, 10.5, 30)
    e = handle()
    assert create(p, c.byref(r), c.byref(e)) == 0
    z = 3 * 65536 // 8 if kind == 1 else 0

    def read(x):
        q = Projected(struct_size=c.sizeof(Projected))
        assert project(e, x, z, c.byref(q)) == 0
        assert q.bx == x % 65536 and q.bz == z
        assert abs(sum(t * t for t in q.dir) - 1.0) < 1e-12
        assert project(None, x, z, c.byref(q)) != 0
        assert b"handle" in diagnostic() and diagnostic() != main_error

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(read, (0, -1, -(1 << 63), (1 << 63) - 1)))
    assert diagnostic() == main_error
    assert release(e) == 0
assert planet_free(p) == 0
