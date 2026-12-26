# c2rs call table, shared by every game of the engine family: address-free entries only, keyed by
# the name the decompile prints (C library and x87 idioms). Same format as a game's table:
#   name -> (Rust template with {0},{1}.., parameter C types as the Rust callee takes them, return C type or None)
#   optional 4th element: the entry's x87-ext form (template, parameter ctypes, return ctype), used by c2rs --x87-ext 1
#   (float10 arguments / result as a2m_x87::X80 under the port's crate::x87::CW)
# A game maps its own CRT addresses to these names in its own table (only exact/near-identified functions).
# Entries copied from reNowhere's common.py (perf-0.4 b1e7021) keep their text; reNowhere moves to this file at migration.
{
 'ROUND': ('crate::gen::c_round({0})', ['double'], 'double'),   # x87 frndint (round to nearest even); (int)/(short) casts of it become fistp (c2rs convert)
 'FST32': ('((({0}) as f32) as f64)', ['double'], 'double'),   # fstp dword: a float kept in a stack slot is rounded to f32 on every store
 'SQRT': ('({0}).sqrt()', ['double'], 'double', ('({0}).sqrt(crate::x87::CW)', ['float10'], 'float10')),   # x87 fsqrt: correctly rounded, equal to f64 sqrt at the 53-bit precision control (CW 0x027f)
 '__ftol': ('({{ let x: f64 = {0}; if x.is_nan() || x >= 9.223372036854775807e18 || x < -9.223372036854775808e18 {{ i64::MIN }} else {{ x.trunc() as i64 }} }})', ['double'], 'longlong', ('({0}).to_i64(a2m_x87::Cw(crate::x87::CW.0 | 0x0c00))', ['float10'], 'longlong')),   # CRT __ftol: fistp qword with truncation
 'fpatan': ('a2m_gen_runtime::crt::fpatan({0}, {1})', ['double', 'double'], 'double', ('a2m_x87::X80::fpatan({0}, {1}, crate::x87::CW)', ['float10', 'float10'], 'float10')),   # x87 FPATAN = atan2(st1, st0) (as reNowhere's helpers::fpatan; per-call proof decides bit-exactness)
 'fcos': ('({0}).cos()', ['double'], 'double', ('({0}).fcos(crate::x87::CW)', ['float10'], 'float10')),   # x87 fcos (f64 cos, not bit-exact: frame-gate tolerance)
 'acos': ('({0}).acos()', ['double'], 'double'),   # CRT acos with its ST0 argument (RenderDecomp custom storage)
 'pow': ('({0}).powf({1})', ['double', 'double'], 'double'),   # CRT pow front end (ST1 base, ST0 exponent; RenderDecomp)
 '_chkstk': ('()', [], None),   # stack probe for a large frame: nothing to do in the port
 '__alloca_probe': ('()', [], None),
 # MSVC C library helpers on the memory image (a2m_gen_runtime::crt)
 '_strstr': ('a2m_gen_runtime::crt::strstr(mem, {0}, {1})', ['uint', 'uint'], 'uint'),
 '_strncpy': ('a2m_gen_runtime::crt::strncpy(mem, {0}, {1}, {2})', ['uint', 'uint', 'uint'], 'uint'),
 '_strncat': ('a2m_gen_runtime::crt::strncat(mem, {0}, {1}, {2})', ['uint', 'uint', 'uint'], 'uint'),
 '__strcmpi': ('a2m_gen_runtime::crt::strcmpi(mem, {0}, {1})', ['uint', 'uint'], 'int'),
 '__itoa': ('a2m_gen_runtime::crt::itoa(mem, {0}, {1}, {2})', ['int', 'uint', 'int'], 'uint'),
 '__allmul': ('a2m_gen_runtime::crt::allmul({0}, {1}, {2}, {3})', ['uint', 'uint', 'uint', 'uint'], 'longlong'),
 '__alldiv': ('a2m_gen_runtime::crt::alldiv({0}, {1}, {2})', ['longlong', 'uint', 'uint'], 'longlong'),
 'ldexp': ('a2m_gen_runtime::crt::ldexp({0}, {1})', ['double', 'int'], 'double'),   # CRT ldexp (masked-exception results)
 'ABS': ('({0}).abs()', ['double'], 'double'),   # x87 fabs (exact: clears the sign bit)
 'fsin': ('({0}).sin()', ['double'], 'double', ('({0}).fsin(crate::x87::CW)', ['float10'], 'float10')),   # x87 fsin (f64 sin, not bit-exact, as fcos; a2m 2026-12-06)
}
